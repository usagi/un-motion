//! 見えなくなった腕と手の、落ち着く先。

use crate::{HandSide, finger_joint_rotation, quat_array_nlerp, quat_from_basis, quat_from_to, quat_inverse, quat_mul, to_body_axes};
use un_motion_frame::{Finger, HandMotion};

/// 選んだ所へ向かう速さ。
pub(crate) const EASE_SECONDS: f32 = 0.3;
/// 指は、手がこれだけ見えないままなら力を抜く。
pub(crate) const RELAX_AFTER_NS: u64 = 600_000_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Place {
	#[default]
	Desk,
	Lap,
	Side,
}

impl Place {
	/// 場所を選べなかった頃の `rest-pose` は、机の上として読む。
	pub(crate) fn named(value: &str) -> Self {
		match value.trim().to_ascii_lowercase().as_str() {
			"rest-lap" => Self::Lap,
			"rest-side" => Self::Side,
			_ => Self::Desk,
		}
	}

	/// 二の腕、ひじから先、手の平の向き。右腕で、右・上・前の順。
	fn directions(self) -> [[f32; 3]; 3] {
		match self {
			Self::Desk => [[0.28, -0.88, 0.38], [-0.38, -0.08, 0.92], [0.10, -1.0, -0.05]],
			Self::Lap => [[0.24, -0.96, 0.12], [-0.30, -0.45, 0.84], [0.05, -0.90, -0.45]],
			Self::Side => [[0.16, -0.98, 0.02], [0.05, -0.98, 0.16], [-1.0, -0.05, 0.10]],
		}
	}

	/// 二の腕、ひじから先、手首の、それぞれ親から見た回転。
	pub(crate) fn arm(self, side: HandSide) -> [[f32; 4]; 3] {
		let mirror = if side == HandSide::Left { -1.0 } else { 1.0 };
		let [upper, lower, palm] = self.directions().map(|[x, y, z]| [x * mirror, y, z]);
		let axis = side.arm_rest_axis();
		let shoulder = quat_from_to(axis, upper);
		let along = quat_mul(quat_from_to(upper, lower), shoulder);
		let hand = quat_from_basis(axis, [0.0, -1.0, 0.0], lower, palm).unwrap_or(along);
		// 手の平を返すひねりは、ひじから先と手首で分け合う。
		let forearm = quat_array_nlerp(along, hand, 0.5);
		[
			shoulder,
			quat_mul(quat_inverse(shoulder), forearm),
			quat_mul(quat_inverse(forearm), hand),
		]
	}
}

/// `dt` 秒でどれだけ近づくか。コマ数が違っても同じ速さになる。
pub(crate) fn ease(since_ns: u64) -> f32 {
	1.0 - (-(since_ns as f32 * 1e-9) / EASE_SECONDS).exp()
}

/// 力を抜いた指へ形を変える。
pub(crate) fn relaxed(hand: &HandMotion, side: HandSide) -> HandMotion {
	let mut hand = hand.clone();
	for finger in &mut hand.fingers {
		let (name, curls) = match finger.finger {
			Finger::Thumb => ("thumb", [0.10, 0.20, 0.15]),
			Finger::Index => ("index", [0.25, 0.32, 0.18]),
			Finger::Middle => ("middle", [0.32, 0.40, 0.22]),
			Finger::Ring => ("ring", [0.38, 0.45, 0.25]),
			Finger::Little => ("little", [0.42, 0.45, 0.26]),
			Finger::Unknown => continue,
		};
		for ((joint, segment), curl) in finger.joints.iter_mut().zip(["Proximal", "Intermediate", "Distal"]).zip(curls) {
			joint.rotation = Some(to_body_axes(finger_joint_rotation(side.prefix(), name, segment, curl, 0.0)));
		}
	}
	hand
}

#[cfg(test)]
mod tests {
	use super::*;

	fn turn(v: [f32; 3], q: [f32; 4]) -> [f32; 3] {
		let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
		let axis = [q[0], q[1], q[2]];
		let t = cross(axis, v).map(|c| c * 2.0);
		let u = cross(axis, t);
		[0, 1, 2].map(|i| v[i] + q[3] * t[i] + u[i])
	}

	#[test]
	fn arms_settle_where_they_were_told() {
		for (place, name) in [(Place::Desk, "rest-pose"), (Place::Lap, "rest-lap"), (Place::Side, "rest-side")] {
			assert_eq!(Place::named(name), place);
			for side in [HandSide::Left, HandSide::Right] {
				let out = side.arm_rest_axis()[0];
				let [shoulder, elbow, wrist] = place.arm(side);
				let forearm = quat_mul(shoulder, elbow);
				let hand = quat_mul(forearm, wrist);
				let upper = turn(side.arm_rest_axis(), shoulder);
				let lower = turn(side.arm_rest_axis(), forearm);
				let palm = turn([0.0, -1.0, 0.0], hand);
				assert!(upper[1] < -0.8 && upper[0] * out > 0.0, "{place:?} {upper:?}");
				let height = upper[1] + lower[1];
				match place {
					Place::Desk => assert!(lower[2] > 0.8 && lower[0] * out < 0.0 && palm[1] < -0.9 && height > -1.1),
					Place::Lap => assert!(lower[2] > 0.7 && palm[1] < -0.7 && height < -1.2),
					Place::Side => assert!(lower[1] < -0.9 && palm[0] * out < -0.9),
				}
				// 手首は無理な角度にしない。
				assert!(2.0 * wrist[3].abs().min(1.0).acos() < 1.0, "{place:?} {wrist:?}");
			}
		}
	}

	#[test]
	fn easing_does_not_depend_on_the_frame_rate() {
		let left = |frames: u32| (0..frames).fold(1.0_f32, |left, _| left * (1.0 - ease(600_000_000 / frames as u64)));
		assert!((left(18) - left(72)).abs() < 1e-3);
	}
}
