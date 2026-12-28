//! 乗り出し。いつもの座り位置から、頭が前後左右へどれだけ動いたかを測る。
//!
//! 長さは肩幅を 1 とする。前後は顔の大きさから、左右は画面の中の位置とその距離から出す。

use crate::{Point3, camera_model, distance3d};
use un_motion_mediapipe_native::{FACE_LANDMARK_COUNT, NativeFace};

/// 顔の横幅 (こめかみの間) と両目の外側の間を足した長さ。人による差は1割ほど。
const FACE_SPAN: f32 = (0.145 + 0.090) / 0.35;
const LIMIT: f32 = 1.5;
/// 座り位置を決めるまでに見る長さ。
const SETTLE_NS: u64 = 1_000_000_000;
/// 座り位置をゆっくり追う速さ (秒)。
const FOLLOW_SECONDS: f32 = 120.0;
/// これより長く顔が無ければ、戻った時に座り位置を決め直す。
const LEFT_SEAT_NS: u64 = 10_000_000_000;
const HOME_SECONDS: f32 = 0.6;
const MAX_SPEED: f32 = 4.0;

#[derive(Clone, Debug, Default)]
pub(crate) struct Lean {
	seat: Option<[f32; 2]>,
	first: Vec<(u64, [f32; 2])>,
	seen_ns: Option<u64>,
	last_ns: Option<u64>,
	value: [f32; 2],
	gap: [f32; 2],
}

impl Lean {
	/// 右 (本人から見て) と前へのずれ。座り位置が決まるまでは 0。顔が無くなると 0 へ戻し、
	/// 戻り終えてから `None` にする。途中で消すと、受け手の体がずれた所に残る。
	pub(crate) fn update(&mut self, face: &NativeFace, size: (u32, u32), angle: f32, now: u64, wait_ns: u64) -> Option<[f32; 2]> {
		let dt = self
			.last_ns
			.replace(now)
			.map_or(0.0, |last| now.saturating_sub(last) as f32 * 1e-9)
			.min(0.25);
		let Some(at) = head_position(face, size, angle) else {
			self.gap = [0.0; 2];
			let gone = now.saturating_sub(self.seen_ns?);
			if gone > LEFT_SEAT_NS {
				self.seat = None;
			}
			self.first.clear();
			if gone > wait_ns {
				let keep = (-dt / HOME_SECONDS).exp();
				self.value = self.value.map(|v| v * keep);
			}
			return (gone <= wait_ns && self.seat.is_some() || self.value.iter().any(|v| v.abs() > 0.005)).then_some(self.value);
		};
		// カメラが切れている間は、呼ばれもしない。
		if self.seen_ns.is_some_and(|seen| now.saturating_sub(seen) > LEFT_SEAT_NS) {
			self.seat = None;
			self.first.clear();
		}
		self.seen_ns = Some(now);
		let Some(seat) = &mut self.seat else {
			self.first.push((now, at));
			if now.saturating_sub(self.first[0].0) >= SETTLE_NS && self.first.len() >= 5 {
				self.seat = Some([0, 1].map(|axis| middle(self.first.iter().map(|(_, p)| p[axis]).collect())));
				self.first = Vec::new();
			}
			self.value = self.value.map(|v| v * (-dt / HOME_SECONDS).exp());
			return Some(self.value);
		};
		for axis in 0..2 {
			seat[axis] += (at[axis] - seat[axis]) * smooth(dt, FOLLOW_SECONDS);
			let target = (at[axis] - seat[axis]).clamp(-LIMIT, LIMIT);
			// 顔の大きさは、止まっていても1コマごとに1〜2%ばらつく。ずれが同じ向きに続いた時だけ、動いたとみなして速く追う。
			self.gap[axis] += (target - self.value[axis] - self.gap[axis]) * smooth(dt, 0.15);
			let cutoff = (0.3 + 30.0 * (self.gap[axis].abs() - 0.03).max(0.0)).min(6.0);
			let step = (target - self.value[axis]) * smooth(dt, 1.0 / (std::f32::consts::TAU * cutoff));
			self.value[axis] += step.clamp(-MAX_SPEED * dt, MAX_SPEED * dt);
		}
		Some(self.value)
	}
}

fn smooth(dt: f32, seconds: f32) -> f32 {
	1.0 - (-dt / seconds).exp()
}

fn middle(mut values: Vec<f32>) -> f32 {
	values.sort_by(f32::total_cmp);
	values[values.len() / 2]
}

/// カメラから見た頭の位置。右 (本人から見て) と、カメラへ近づく向き。
fn head_position(face: &NativeFace, (width, height): (u32, u32), angle: f32) -> Option<[f32; 2]> {
	if face.landmark_count < FACE_LANDMARK_COUNT as u32 {
		return None;
	}
	let camera = camera_model(width, height, angle);
	// 奥行きの点は横幅と同じ物差しで届く。3つの向きをそろえるので、横を向いても長さは変わらない。
	let at = |index: usize| {
		let p = face.landmarks[index];
		Point3 {
			x: (0.5 - p.x) * 2.0 * camera.tan_x,
			y: (0.5 - p.y) * 2.0 * camera.tan_y,
			z: p.z * 2.0 * camera.tan_x,
		}
	};
	let sides = [at(234), at(454)];
	let span = distance3d(sides[0], sides[1]) + distance3d(at(33), at(263));
	let away = FACE_SPAN / span;
	let right = (sides[0].x + sides[1].x) * 0.5 * away;
	(span > 0.01 && away.is_finite() && right.is_finite()).then_some([right, -away])
}

#[cfg(test)]
mod tests {
	use super::*;
	use un_motion_mediapipe_native::NativeLandmark;

	const SIZE: (u32, u32) = (640, 480);
	const WAIT: u64 = 1_000_000_000;

	/// 右 `x`、カメラからの距離 `away` に、`yaw` だけ横を向いた顔を置く。
	fn face(x: f32, away: f32, yaw: f32) -> NativeFace {
		let camera = camera_model(SIZE.0, SIZE.1, 70.0);
		let mut face = NativeFace {
			landmark_count: FACE_LANDMARK_COUNT as u32,
			..NativeFace::default()
		};
		for (index, half) in [(234, -0.0725), (454, 0.0725), (33, -0.045), (263, 0.045)] {
			let half = half / 0.35;
			face.landmarks[index] = NativeLandmark {
				x: 0.5 - (x + half * yaw.cos()) / away / (2.0 * camera.tan_x),
				y: 0.5,
				z: half * yaw.sin() / away / (2.0 * camera.tan_x),
				..NativeLandmark::default()
			};
		}
		face
	}

	struct Run(Lean, u64);

	impl Run {
		fn hold(&mut self, face: &NativeFace, seconds: f32) -> Option<[f32; 2]> {
			let mut out = None;
			for _ in 0..(seconds * 60.0) as u32 {
				self.1 += 16_666_667;
				out = self.0.update(face, SIZE, 70.0, self.1, WAIT);
			}
			out
		}
	}

	fn seated() -> Run {
		let mut run = Run(Lean::default(), 0);
		assert_eq!(run.hold(&face(0.1, 1.8, 0.0), 0.5), Some([0.0; 2]));
		let start = run.hold(&face(0.1, 1.8, 0.0), 1.0).unwrap();
		assert!(start.iter().all(|v| v.abs() < 0.01), "{start:?}");
		run
	}

	#[test]
	fn leaning_is_measured_in_shoulder_widths_from_the_seat() {
		let near = |got: [f32; 2], want: [f32; 2]| assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.03), "{got:?} {want:?}");
		let mut run = seated();
		near(run.hold(&face(0.1, 1.3, 0.0), 1.0).unwrap(), [0.0, 0.5]);
		near(run.hold(&face(0.5, 1.8, 0.0), 1.0).unwrap(), [0.4, 0.0]);
		near(run.hold(&face(-0.3, 2.1, 0.0), 1.0).unwrap(), [-0.4, -0.3]);
	}

	#[test]
	fn measuring_noise_does_not_shake_the_body() {
		let mut run = seated();
		let mut last = run.hold(&face(0.1, 1.8, 0.0), 0.02).unwrap()[1];
		let mut most = 0.0_f32;
		for i in 0..600 {
			// 実カメラで測ったばらつき (距離の約2%) を、向きをばらして足す。
			let off = [0.036, -0.022, 0.009, -0.036, 0.028, -0.015][i * 7 % 6];
			let now = run.hold(&face(0.1, 1.8 + off, 0.0), 0.017).unwrap()[1];
			most = most.max((now - last).abs());
			last = now;
		}
		assert!(most < 0.004 && last.abs() < 0.02, "{most} {last}");
	}

	#[test]
	fn turning_the_head_is_not_leaning() {
		let mut run = seated();
		let turned = run.hold(&face(0.1, 1.8, 0.8), 1.0).unwrap();
		assert!(turned.iter().all(|v| v.abs() < 0.02), "{turned:?}");
	}

	#[test]
	fn a_lost_face_waits_and_then_returns_without_a_jump() {
		let mut run = seated();
		let leaned = run.hold(&face(0.1, 1.3, 0.0), 1.0).unwrap();
		let none = NativeFace::default();
		assert_eq!(run.hold(&none, 0.5), Some(leaned));
		let mut last = leaned[1];
		while let Some([_, z]) = run.hold(&none, 0.02) {
			assert!(z <= last && last - z < 0.03, "{last} {z}");
			last = z;
		}
		assert!(last < 0.01);
		// 席を離れて別の所へ座れば、そこが新しい座り位置になる。
		run.hold(&none, 11.0);
		assert!(run.hold(&face(0.6, 1.4, 0.0), 0.5).unwrap().iter().all(|v| v.abs() < 0.01));
		let fresh = run.hold(&face(0.6, 1.4, 0.0), 1.0).unwrap();
		assert!(fresh.iter().all(|v| v.abs() < 0.01), "{fresh:?}");
	}

	#[test]
	fn a_camera_that_was_gone_for_long_finds_the_seat_again() {
		let mut run = seated();
		run.1 += 11_000_000_000;
		let back = run.hold(&face(0.6, 1.4, 0.0), 2.0).unwrap();
		assert!(back.iter().all(|v| v.abs() < 0.01), "{back:?}");
	}

	#[test]
	fn a_new_seat_becomes_the_middle_only_slowly() {
		let mut run = seated();
		let moved = run.hold(&face(0.1, 1.3, 0.0), 5.0).unwrap()[1];
		assert!(moved > 0.45, "{moved}");
		assert!(run.hold(&face(0.1, 1.3, 0.0), 600.0).unwrap()[1] < 0.02);
	}
}
