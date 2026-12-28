//! 画面に描くための「姿」。
//!
//! カメラの画像も、顔の細かな点群も含めない。頭の位置と傾き、目と口の開き、肩から
//! 手首まで、手の節の位置だけに絞る。受信側へ送る動きの正本ではなく、頼まれた時に
//! 最新の1つだけを作る。
//!
//! 座標は、両肩の中央を原点、肩幅を 1 とする。x は鏡で見た向き (本人の右が +)、y は下が +。

use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use un_motion_frame::{HumanoidBone, Quatf, SampleState, TrackingState, UNMotionFrame};
use un_motion_interfaces::SIGN;

/// 読み手がこの間いなければ、点の書き出しをやめる。
const LEASE: Duration = Duration::from_secs(2);

pub type Point = [f32; 2];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Figure {
	pub sequence: u64,
	pub head: Option<FigureHead>,
	pub face: Option<FigureFace>,
	/// 本人の左、右の順。それぞれ肩・ひじ・手首。
	pub arms: [Option<[Point; 3]>; 2],
	/// 本人の左、右の順。21 か所の節。
	pub hands: [Option<Vec<Point>>; 2],
	/// ほかの動きに足している、声の口の開き。マイクから届いていなければ `None`。
	pub voice: Option<f32>,
	/// 今出している合図の名前。
	pub sign: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FigureHead {
	pub center: Point,
	pub width: f32,
	/// 右へ傾けると +。
	pub roll: f32,
	/// 鏡で見て右を向くと +。おおよそ -1 から 1。
	pub yaw: f32,
	/// 上を向くと +。
	pub pitch: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct FigureFace {
	/// 本人の左、右の目の開き。0 で閉じる。
	pub eyes: [f32; 2],
	pub brow: f32,
	pub smile: f32,
	pub mouth: f32,
}

/// 推定エンジンが見つけた点。横は画像の縦を 1 とした長さにそろえておく。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FigurePoints {
	pub head: Option<HeadPoints>,
	/// 左右の順。肩・ひじ・手首と、その確からしさ。
	pub arms: [Option<([Point; 3], [f32; 3])>; 2],
	pub hands: [Option<Vec<Point>>; 2],
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HeadPoints {
	pub top: Point,
	pub chin: Point,
	/// 本人の左、右のこめかみ。
	pub sides: [Point; 2],
	pub nose: Point,
}

/// 点の受け渡し口。読み手がいる間だけ書く。
#[derive(Debug, Default)]
pub struct FigureTap {
	state: Mutex<(Option<Instant>, Option<FigurePoints>)>,
}

impl FigureTap {
	/// 書き手側。読み手がいなければ `make` を呼ばず、待たされもしない。
	pub fn offer(&self, make: impl FnOnce() -> FigurePoints) {
		if let Ok(mut state) = self.state.try_lock()
			&& state.0.is_some_and(|until| Instant::now() < until)
		{
			state.1 = Some(make());
		}
	}

	/// 読み手側。読むたびに期限を延ばす。
	pub fn read(&self) -> Option<FigurePoints> {
		let mut state = self.state.lock().ok()?;
		let now = Instant::now();
		if state.0.is_none_or(|until| now >= until) {
			state.1 = None;
		}
		state.0 = Some(now + LEASE);
		state.1.clone()
	}
}

impl Figure {
	/// 点があれば点から、なければ骨の向きから組み立てる。
	pub fn build(frame: &UNMotionFrame, points: Option<&FigurePoints>) -> Self {
		let mut figure = match points {
			Some(points) => Self::from_points(points),
			None => Self::from_bones(frame),
		};
		figure.sequence = frame.header.sequence;
		figure.face = face(frame);
		figure.sign = sign(frame);
		figure
	}

	fn from_points(points: &FigurePoints) -> Self {
		let shoulders = match &points.arms {
			[Some((left, _)), Some((right, _))] => Some([left[0], right[0]]),
			_ => None,
		};
		let head_width = points.head.map(|h| distance(h.sides[0], h.sides[1]));
		// 横を向くと肩幅が縮むので、頭の幅からの見積もりを下限にする。
		let unit = shoulders.map_or(0., |s| distance(s[0], s[1])).max(head_width.unwrap_or(0.) * 1.6);
		if !unit.is_finite() || unit < 1e-3 {
			return Self::default();
		}
		let origin = match (shoulders, points.head) {
			(Some(s), _) => middle(s[0], s[1]),
			(None, Some(h)) => [h.chin[0], h.chin[1] + unit * 0.22],
			_ => return Self::default(),
		};
		let place = |p: Point| [(origin[0] - p[0]) / unit, (p[1] - origin[1]) / unit];
		let head = points.head.map(|h| {
			let [left, right] = h.sides.map(place);
			let (top, chin, nose) = (place(h.top), place(h.chin), place(h.nose));
			let width = distance(left, right).max(1e-3);
			FigureHead {
				center: middle(top, chin),
				width,
				roll: (right[1] - left[1]).atan2(right[0] - left[0]),
				yaw: ((nose[0] - (left[0] + right[0]) * 0.5) / width * 2.).clamp(-1., 1.),
				pitch: 0.,
			}
		});
		let arms = points
			.arms
			.map(|arm| arm.filter(|(_, seen)| seen[1] > 0.4).map(|(points, _)| points.map(place)));
		let hands = points
			.hands
			.clone()
			.map(|hand| hand.map(|points| points.into_iter().map(place).collect()));
		Self {
			head,
			arms,
			hands,
			..Self::default()
		}
	}

	/// 基準の立ち姿 (T の姿勢) を、骨の向きで動かす。
	fn from_bones(frame: &UNMotionFrame) -> Self {
		let turn = |bone: HumanoidBone| -> Option<Quatf> {
			let pose = frame.body.as_ref()?.humanoid.as_ref()?;
			let sample = pose.bones.iter().find(|b| b.bone == bone && b.state != SampleState::Missing)?;
			sample.transform.rotation
		};
		let chain = |start: Quatf, bones: &[HumanoidBone]| bones.iter().fold(start, |q, &b| turn(b).map_or(q, |r| multiply(q, r)));
		let still = Quatf {
			x: 0.,
			y: 0.,
			z: 0.,
			w: 1.,
		};
		use HumanoidBone::*;
		let chest = chain(still, &[Spine, Chest, UpperChest]);
		let head_turn = turn(Head).or_else(|| {
			let face = frame.face.as_ref()?;
			(face.tracking_state != TrackingState::Lost).then_some(face.head.as_ref()?.rotation?)
		});
		let head = head_turn.map(|turn_head| {
			let q = multiply(chain(chest, &[Neck]), turn_head);
			let (front, up) = (rotate(q, [0., 0., 1.]), rotate(q, [0., 1., 0.]));
			FigureHead {
				center: [up[0] * 0.30, -0.30 - up[1] * 0.30],
				width: 0.42,
				roll: up[0].atan2(up[1]),
				yaw: front[0].clamp(-1., 1.),
				pitch: front[1].clamp(-1., 1.),
			}
		});
		let arm = |side: f32, shoulder: HumanoidBone, upper: HumanoidBone, lower: HumanoidBone| {
			turn(upper)?;
			let upper_turn = chain(chest, &[shoulder, upper]);
			let lower_turn = chain(upper_turn, &[lower]);
			let reach = |from: Point, q: Quatf, length: f32| {
				let v = rotate(q, [side, 0., 0.]);
				[from[0] + v[0] * length, from[1] - v[1] * length]
			};
			let start = [side * 0.5, 0.];
			let elbow = reach(start, upper_turn, 0.72);
			Some([start, elbow, reach(elbow, lower_turn, 0.66)])
		};
		Self {
			head,
			arms: [
				arm(-1., LeftShoulder, LeftUpperArm, LeftLowerArm),
				arm(1., RightShoulder, RightUpperArm, RightLowerArm),
			],
			..Self::default()
		}
	}
}

fn sign(frame: &UNMotionFrame) -> Option<String> {
	#[derive(Deserialize)]
	struct Sign {
		name: String,
		held: bool,
	}
	let found = frame
		.metadata
		.extensions
		.iter()
		.find(|e| (e.namespace.as_str(), e.name.as_str()) == SIGN)?;
	let sign: Sign = serde_json::from_str(&found.value).ok()?;
	sign.held.then_some(sign.name)
}

fn face(frame: &UNMotionFrame) -> Option<FigureFace> {
	let face = frame.face.as_ref().filter(|f| !f.expressions.is_empty())?;
	// 送り手ごとに大文字小文字や区切りが違う。
	let value = |names: &[&str]| {
		let plain = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_ascii_lowercase();
		face.expressions
			.iter()
			.filter(|e| e.value.is_finite() && names.contains(&plain(&e.name).as_str()))
			.map(|e| e.value.clamp(0., 1.))
			.fold(0., f32::max)
	};
	let both = value(&["blink"]);
	Some(FigureFace {
		eyes: [
			1. - value(&["eyeblinkleft", "blinkl", "blinkleft"]).max(both),
			1. - value(&["eyeblinkright", "blinkr", "blinkright"]).max(both),
		],
		brow: value(&["browinnerup", "surprised"]) - value(&["browdownleft", "browdownright", "angry"]),
		smile: value(&["mouthsmileleft", "mouthsmileright", "joy", "happy", "fun", "relaxed"]),
		mouth: value(&["jawopen", "a", "aa", "o", "oh", "unmica", "unmico"])
			.max(value(&["e", "ee", "i", "ih", "u", "ou", "unmice", "unmici", "unmicu"]) * 0.5),
	})
}

fn distance(a: Point, b: Point) -> f32 {
	(a[0] - b[0]).hypot(a[1] - b[1])
}

fn middle(a: Point, b: Point) -> Point {
	[(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5]
}

fn multiply(a: Quatf, b: Quatf) -> Quatf {
	Quatf {
		x: a.w * b.x + a.x * b.w + a.y * b.z - a.z * b.y,
		y: a.w * b.y - a.x * b.z + a.y * b.w + a.z * b.x,
		z: a.w * b.z + a.x * b.y - a.y * b.x + a.z * b.w,
		w: a.w * b.w - a.x * b.x - a.y * b.y - a.z * b.z,
	}
}

fn rotate(q: Quatf, v: [f32; 3]) -> [f32; 3] {
	let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
	let axis = [q.x, q.y, q.z];
	let t = cross(axis, v).map(|c| c * 2.);
	let u = cross(axis, t);
	[v[0] + q.w * t[0] + u[0], v[1] + q.w * t[1] + u[1], v[2] + q.w * t[2] + u[2]]
}

#[cfg(test)]
mod tests {
	use super::*;
	use un_motion_frame::{BodyMotion, BoneSample, HumanoidPose, TransformSample};

	fn frame_with(bones: &[(HumanoidBone, Quatf)]) -> UNMotionFrame {
		let mut frame = UNMotionFrame::new(7);
		let bones = bones
			.iter()
			.map(|&(bone, rotation)| BoneSample {
				bone,
				transform: TransformSample {
					translation: None,
					rotation: Some(rotation),
					scale: None,
					linear_velocity: None,
					angular_velocity: None,
				},
				confidence: 1.,
				source_index: None,
				state: SampleState::Valid,
			})
			.collect();
		frame.body = Some(BodyMotion {
			tracking_state: TrackingState::Valid,
			confidence: 1.,
			humanoid: Some(HumanoidPose { root: None, bones }),
		});
		frame
	}

	fn about(axis: usize, angle: f32) -> Quatf {
		let (s, w) = (angle * 0.5).sin_cos();
		let mut v = [0.; 3];
		v[axis] = s;
		Quatf {
			x: v[0],
			y: v[1],
			z: v[2],
			w,
		}
	}

	#[test]
	fn points_become_a_mirrored_figure_in_shoulder_widths() {
		// 画像では、本人の右肩が左側に写る。
		let points = FigurePoints {
			head: Some(HeadPoints {
				top: [0.5, 0.1],
				chin: [0.5, 0.3],
				sides: [[0.58, 0.2], [0.42, 0.2]],
				nose: [0.5, 0.2],
			}),
			arms: [
				Some(([[0.7, 0.5], [0.8, 0.7], [0.8, 0.4]], [1.; 3])),
				Some(([[0.3, 0.5], [0.2, 0.7], [0.2, 0.4]], [1., 0.1, 1.])),
			],
			hands: [None, Some(vec![[0.2, 0.4]; 21])],
		};
		let figure = Figure::build(&UNMotionFrame::new(3), Some(&points));
		let left = figure.arms[0].unwrap();
		assert!((left[0][0] + 0.5).abs() < 1e-4 && left[0][1].abs() < 1e-4, "{left:?}");
		assert!(figure.arms[1].is_none(), "見えないひじは描かない");
		assert!(figure.hands[1].as_ref().unwrap()[0][0] > 0.5, "本人の右手は、鏡でも右");
		let head = figure.head.unwrap();
		assert!(head.roll.abs() < 1e-4 && head.yaw.abs() < 1e-4 && head.center[1] < -0.5, "{head:?}");
		assert_eq!(figure.sequence, 3);
	}

	#[test]
	fn a_sign_shows_only_while_it_is_held() {
		let mut frame = UNMotionFrame::new(1);
		assert_eq!(Figure::build(&frame, None).sign, None);
		for (held, shown) in [(true, Some("heart")), (false, None)] {
			frame.metadata.extensions = vec![un_motion_frame::MotionExtension {
				namespace: SIGN.0.into(),
				name: SIGN.1.into(),
				value: format!(r#"{{"name":"heart","count":1,"held":{held}}}"#),
			}];
			assert_eq!(Figure::build(&frame, None).sign.as_deref(), shown);
		}
	}

	#[test]
	fn bones_alone_still_make_a_figure() {
		use HumanoidBone::*;
		let quarter = std::f32::consts::FRAC_PI_2;
		let figure = Figure::build(
			&frame_with(&[
				(RightUpperArm, about(2, -quarter)),
				(LeftUpperArm, about(2, quarter)),
				(Head, about(1, 0.5)),
			]),
			None,
		);
		let [left, right] = figure.arms.map(Option::unwrap);
		assert!(right[2][1] > 1.3 && (right[2][0] - 0.5).abs() < 1e-3, "{right:?}");
		assert!(left[2][1] > 1.3 && (left[2][0] + 0.5).abs() < 1e-3, "{left:?}");
		assert!(figure.head.unwrap().yaw > 0.4);
		assert!(Figure::build(&UNMotionFrame::new(1), None).head.is_none());
	}

	#[test]
	fn points_are_only_taken_while_someone_reads() {
		let tap = FigureTap::default();
		tap.offer(|| panic!("読み手がいない間は作らない"));
		assert_eq!(tap.read(), None);
		tap.offer(FigurePoints::default);
		assert_eq!(tap.read(), Some(FigurePoints::default()));
	}
}
