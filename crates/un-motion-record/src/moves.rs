//! ほかの形のファイルとやり取りする、形を問わない体の動き。
//!
//! 向きは UNMotionFrame と同じ。左手系で、+X が本人の右、+Y が上、+Z が正面。回転は腕を真横へ伸ばした
//! 姿勢からの、親の骨に対する物。位置はメートル。

use anyhow::ensure;
use un_motion_frame::{
	ARKIT_EXPRESSIONS, BodyMotion, BoneSample, ExpressionSample, EyeMotion, FaceMotion, Finger, FingerPose, GazeSample, HandMotion,
	HumanoidBone, HumanoidPose, LengthUnit, MotionHeader, MouthMotion, MouthOrigin, MouthState, Quatf, SampleState, TrackingState,
	TransformSample, UNMotionFrame, Vec3f,
};

use crate::{
	blend::mix,
	clip::{Clip, ClipWriter},
	quat::{Q, STILL, V, add, mul, normal, sub, turn, unit},
};

/// 書く時の、1 秒のコマ数。
pub(crate) const RATE: u32 = 60;
/// 体の骨 22 本と、指の骨 30 本。
pub(crate) const JOINTS: usize = 52;
pub(crate) const FINGERS: usize = 22;

pub(crate) struct Joint {
	/// VRM の骨の名前。
	pub vrm: &'static str,
	pub parent: Option<usize>,
	/// 書き出す棒人間での、親からの位置。
	pub at: V,
}

pub(crate) const HIPS: usize = 0;
pub(crate) const SPINE: usize = 1;
pub(crate) const CHEST: usize = 2;
pub(crate) const UPPER_CHEST: usize = 3;
pub(crate) const NECK: usize = 4;
pub(crate) const HEAD: usize = 5;
/// 左の番号。右は `ARM` や `LEG` を足す。
pub(crate) const SHOULDER: usize = 6;
pub(crate) const UPPER_ARM: usize = 7;
pub(crate) const LOWER_ARM: usize = 8;
pub(crate) const HAND: usize = 9;
pub(crate) const UPPER_LEG: usize = 14;
pub(crate) const LOWER_LEG: usize = 15;
pub(crate) const FOOT: usize = 16;
pub(crate) const TOES: usize = 17;
/// 右の骨までの数。腕も脚も同じ。
pub(crate) const RIGHT: usize = 4;
pub(crate) const RIGHT_FINGERS: usize = 15;

/// 並びは `HumanoidBone` と同じ。その後に、左手、右手の指が親指から続く。
/// 手足はまっすぐ伸ばし、つま先を高さ 0 に置く。
pub(crate) const BODY: [Joint; JOINTS] = {
	const fn j(vrm: &'static str, parent: usize, x: f32, y: f32, z: f32) -> Joint {
		Joint {
			vrm,
			parent: Some(parent),
			at: [x, y, z],
		}
	}
	[
		Joint {
			vrm: "hips",
			parent: None,
			at: [0., 0.89, 0.],
		},
		j("spine", 0, 0., 0.05, 0.),
		j("chest", 1, 0., 0.08, 0.),
		j("upperChest", 2, 0., 0.09, 0.),
		j("neck", 3, 0., 0.11, -0.02),
		j("head", 4, 0., 0.06, 0.),
		j("leftShoulder", 3, -0.035, 0.07, -0.02),
		j("leftUpperArm", 6, -0.05, 0., 0.),
		j("leftLowerArm", 7, -0.22, 0., 0.),
		j("leftHand", 8, -0.19, 0., 0.),
		j("rightShoulder", 3, 0.035, 0.07, -0.02),
		j("rightUpperArm", 10, 0.05, 0., 0.),
		j("rightLowerArm", 11, 0.22, 0., 0.),
		j("rightHand", 12, 0.19, 0., 0.),
		j("leftUpperLeg", 0, -0.065, -0.09, 0.),
		j("leftLowerLeg", 14, 0., -0.36, 0.),
		j("leftFoot", 15, 0., -0.37, 0.),
		j("leftToes", 16, 0., -0.07, 0.1),
		j("rightUpperLeg", 0, 0.065, -0.09, 0.),
		j("rightLowerLeg", 18, 0., -0.36, 0.),
		j("rightFoot", 19, 0., -0.37, 0.),
		j("rightToes", 20, 0., -0.07, 0.1),
		j("leftThumbMetacarpal", 9, -0.021, -0.004, 0.015),
		j("leftThumbProximal", 22, -0.02, 0., 0.02),
		j("leftThumbDistal", 23, -0.018, 0., 0.018),
		j("leftIndexProximal", 9, -0.068, 0., 0.02),
		j("leftIndexIntermediate", 25, -0.023, 0., 0.),
		j("leftIndexDistal", 26, -0.018, 0., 0.),
		j("leftMiddleProximal", 9, -0.07, 0., 0.),
		j("leftMiddleIntermediate", 28, -0.026, 0., 0.),
		j("leftMiddleDistal", 29, -0.021, 0., 0.),
		j("leftRingProximal", 9, -0.067, 0., -0.015),
		j("leftRingIntermediate", 31, -0.023, 0., 0.),
		j("leftRingDistal", 32, -0.019, 0., 0.),
		j("leftLittleProximal", 9, -0.063, 0., -0.03),
		j("leftLittleIntermediate", 34, -0.016, 0., 0.),
		j("leftLittleDistal", 35, -0.013, 0., 0.),
		j("rightThumbMetacarpal", 13, 0.021, -0.004, 0.015),
		j("rightThumbProximal", 37, 0.02, 0., 0.02),
		j("rightThumbDistal", 38, 0.018, 0., 0.018),
		j("rightIndexProximal", 13, 0.068, 0., 0.02),
		j("rightIndexIntermediate", 40, 0.023, 0., 0.),
		j("rightIndexDistal", 41, 0.018, 0., 0.),
		j("rightMiddleProximal", 13, 0.07, 0., 0.),
		j("rightMiddleIntermediate", 43, 0.026, 0., 0.),
		j("rightMiddleDistal", 44, 0.021, 0., 0.),
		j("rightRingProximal", 13, 0.067, 0., -0.015),
		j("rightRingIntermediate", 46, 0.023, 0., 0.),
		j("rightRingDistal", 47, 0.019, 0., 0.),
		j("rightLittleProximal", 13, 0.063, 0., -0.03),
		j("rightLittleIntermediate", 49, 0.016, 0., 0.),
		j("rightLittleDistal", 50, 0.013, 0., 0.),
	]
};

/// 腰から足首までの高さ。体の大きさの違う動きを、この棒人間の大きさに合わせる。
pub(crate) const LEG: f32 = 0.82;
/// 両方の腕の付け根の間。
/// コマの端の時刻は、丸めでわずかに足りないことがある（コマ）。
pub(crate) const NEAR: f64 = 0.01;
/// 書き出せる長さの上限（6 時間）。
const MAX_LENGTH: u64 = 6 * 3600 * 1_000_000_000;
const SHOULDER_WIDTH: f32 = 0.17;

const BONES: [HumanoidBone; FINGERS] = [
	HumanoidBone::Hips,
	HumanoidBone::Spine,
	HumanoidBone::Chest,
	HumanoidBone::UpperChest,
	HumanoidBone::Neck,
	HumanoidBone::Head,
	HumanoidBone::LeftShoulder,
	HumanoidBone::LeftUpperArm,
	HumanoidBone::LeftLowerArm,
	HumanoidBone::LeftHand,
	HumanoidBone::RightShoulder,
	HumanoidBone::RightUpperArm,
	HumanoidBone::RightLowerArm,
	HumanoidBone::RightHand,
	HumanoidBone::LeftUpperLeg,
	HumanoidBone::LeftLowerLeg,
	HumanoidBone::LeftFoot,
	HumanoidBone::LeftToes,
	HumanoidBone::RightUpperLeg,
	HumanoidBone::RightLowerLeg,
	HumanoidBone::RightFoot,
	HumanoidBone::RightToes,
];
const DIGITS: [Finger; 5] = [Finger::Thumb, Finger::Index, Finger::Middle, Finger::Ring, Finger::Little];

/// ある時の体。無い所は、動きが分からない所。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Shot {
	pub joints: [Option<Q>; JOINTS],
	/// 腰の、立っている時からのずれ。
	pub place: Option<V>,
	/// 頭から見た、目の向き。
	pub look: Option<V>,
	/// 声の「あいうえお」。
	pub vowels: Option<[f32; 5]>,
	/// `Moves::faces` と同じ並び。
	pub faces: Vec<f32>,
}

impl Default for Shot {
	fn default() -> Self {
		Self {
			joints: [None; JOINTS],
			place: None,
			look: None,
			vowels: None,
			faces: Vec::new(),
		}
	}
}

/// 等しい間隔で並べた動き。
#[derive(Clone, Debug, Default)]
pub(crate) struct Moves {
	/// 1 秒のコマ数。
	pub rate: f64,
	/// 表情の名前。ARKit の名前か、`vrm1:` などの付いた名前。
	pub faces: Vec<String>,
	pub shots: Vec<Shot>,
}

impl Moves {
	/// 記録の `start` から `end` まで（ns）。
	pub fn from_clip(clip: &mut Clip, start: u64, end: u64) -> anyhow::Result<Self> {
		ensure!(start <= end, "nothing is left between the start and the end");
		ensure!(end - start <= MAX_LENGTH, "the motion is too long");
		let mut moves = Self {
			rate: f64::from(RATE),
			..Self::default()
		};
		let step = 1e9 / moves.rate;
		let mut n = 0_u64;
		let mut hips = None;
		loop {
			let at = start + (n as f64 * step).round() as u64;
			if at > end {
				break;
			}
			let frame = match clip.around(at)? {
				((_, before), None) => before,
				((from, before), Some((to, after))) => mix(&before, &after, (at - from) as f32 / (to - from) as f32),
			};
			moves.push(&frame, &mut hips);
			n += 1;
		}
		moves.fill();
		Ok(moves)
	}

	/// `stand` は、最初に届いた腰の位置。VMC は、体の移動を腰の骨の位置で伝えてくる。
	fn push(&mut self, frame: &UNMotionFrame, stand: &mut Option<V>) {
		let mut shot = Shot::default();
		if let Some(pose) = frame.body.as_ref().and_then(|b| b.humanoid.as_ref()) {
			for bone in pose.bones.iter().filter(|b| b.state != SampleState::Missing) {
				if let Some(slot) = shot.joints[..FINGERS].get_mut(bone.bone as usize) {
					*slot = bone.transform.rotation.map(from_quat);
				}
			}
			if let Some(root) = &pose.root {
				let size = match frame.header.length_unit {
					LengthUnit::Meter => Some(1.),
					LengthUnit::ShoulderWidth => Some(SHOULDER_WIDTH),
					_ => None,
				};
				shot.place = root.translation.zip(size).map(|(v, size)| [v.x, v.y, v.z].map(|c| c * size));
				if let Some(q) = root.rotation.map(from_quat) {
					shot.joints[HIPS] = Some(shot.joints[HIPS].map_or(q, |hips| mul(q, hips)));
				}
			}
			let hips = pose
				.bones
				.iter()
				.find(|b| b.bone as usize == HIPS && b.state != SampleState::Missing)
				.and_then(|b| b.transform.translation)
				.filter(|_| frame.header.length_unit == LengthUnit::Meter);
			if let Some(at) = hips.map(|v| [v.x, v.y, v.z]) {
				let moved = sub(at, *stand.get_or_insert(at));
				let root = pose.root.as_ref().and_then(|r| r.rotation).map_or(STILL, from_quat);
				shot.place = Some(add(shot.place.unwrap_or_default(), turn(root, moved)));
			}
		}
		for (side, hand) in [&frame.left_hand, &frame.right_hand].into_iter().enumerate() {
			let Some(hand) = hand else { continue };
			let wrist = &mut shot.joints[HAND + side * RIGHT];
			*wrist = wrist.or(hand.wrist.as_ref().and_then(|w| w.rotation).map(from_quat));
			for finger in &hand.fingers {
				let Some(digit) = DIGITS.iter().position(|d| *d == finger.finger) else {
					continue;
				};
				for (n, joint) in finger.joints.iter().take(3).enumerate() {
					shot.joints[FINGERS + side * RIGHT_FINGERS + digit * 3 + n] = joint.rotation.map(from_quat);
				}
			}
		}
		if let Some(eyes) = &frame.eyes {
			let gaze = |g: &Option<GazeSample>| g.as_ref().map(|g| [g.direction.x, g.direction.y, g.direction.z]);
			shot.look = match (gaze(&eyes.left_gaze), gaze(&eyes.right_gaze)) {
				(Some(a), Some(b)) => Some(normal(add(a, b))),
				(a, b) => gaze(&eyes.combined_gaze).or(a).or(b).map(normal),
			};
		}
		shot.vowels = frame.mouth.as_ref().filter(|m| m.origin == MouthOrigin::Voice).map(|m| m.vowels);
		for face in frame
			.face
			.iter()
			.flat_map(|f| &f.expressions)
			.filter(|e| e.state != SampleState::Missing)
		{
			let name = canonical(&face.name);
			let place = self.faces.iter().position(|n| *n == name).unwrap_or_else(|| {
				self.faces.push(name);
				self.faces.len() - 1
			});
			if shot.faces.len() <= place {
				shot.faces.resize(place + 1, 0.);
			}
			shot.faces[place] = face.value.clamp(0., 1.);
		}
		self.shots.push(shot);
	}

	/// 途中で分からなくなった所は、前の姿勢のままにする。始めの抜けは、最初に分かった姿勢で埋める。
	pub fn fill(&mut self) {
		for shot in &mut self.shots {
			shot.faces.resize(self.faces.len(), 0.);
		}
		let first = |get: fn(&Shot, usize) -> bool, n| self.shots.iter().position(|s| get(s, n));
		let mut last = Shot::default();
		for n in 0..JOINTS {
			last.joints[n] = first(|s, n| s.joints[n].is_some(), n).and_then(|at| self.shots[at].joints[n]);
		}
		last.place = self.shots.iter().find_map(|s| s.place);
		last.look = self.shots.iter().find_map(|s| s.look);
		let voice = self.shots.iter().any(|s| s.vowels.is_some());
		for shot in &mut self.shots {
			for (joint, last) in shot.joints.iter_mut().zip(&mut last.joints) {
				*last = joint.or(*last);
				*joint = *last;
			}
			last.place = shot.place.or(last.place);
			last.look = shot.look.or(last.look);
			(shot.place, shot.look) = (last.place, last.look);
			if voice && shot.vowels.is_none() {
				shot.vowels = Some([0.; 5]);
			}
		}
	}

	/// 流せる記録にする。止まったポーズ 1 つだけなら、その姿勢を 1 秒保つ。
	pub fn into_clip(self) -> anyhow::Result<Clip> {
		let mut writer = ClipWriter::new(Vec::new(), true)?;
		for (n, shot) in self.shots.iter().enumerate() {
			writer.write((n as f64 * 1e9 / self.rate).round() as u64, &self.frame(shot))?;
		}
		if let [pose] = &self.shots[..] {
			writer.write(1_000_000_000, &self.frame(pose))?;
		}
		Clip::read(&writer.finish()?[..])
	}

	fn frame(&self, shot: &Shot) -> UNMotionFrame {
		let mut frame = UNMotionFrame::new(0);
		frame.header = MotionHeader {
			length_unit: LengthUnit::Meter,
			..frame.header
		};
		let bones: Vec<_> = shot.joints[..FINGERS]
			.iter()
			.zip(BONES)
			.filter_map(|(q, bone)| {
				Some(BoneSample {
					bone,
					transform: turned((*q)?),
					confidence: 1.,
					source_index: None,
					state: SampleState::Valid,
				})
			})
			.collect();
		let root = shot.place.map(|v| TransformSample {
			translation: Some(to_vec(v)),
			rotation: None,
			..turned([0., 0., 0., 1.])
		});
		if root.is_some() || !bones.is_empty() {
			frame.body = Some(BodyMotion {
				tracking_state: TrackingState::Valid,
				confidence: 1.,
				humanoid: Some(HumanoidPose { root, bones }),
			});
		}
		(frame.left_hand, frame.right_hand) = (hand(shot, 0), hand(shot, 1));
		if !self.faces.is_empty() {
			frame.face = Some(FaceMotion {
				tracking_state: TrackingState::Valid,
				confidence: 1.,
				head: None,
				expressions: self
					.faces
					.iter()
					.zip(&shot.faces)
					.map(|(name, value)| ExpressionSample {
						name: name.clone(),
						value: value.clamp(0., 1.),
						confidence: 1.,
						source_index: None,
						state: SampleState::Valid,
					})
					.collect(),
			});
		}
		frame.eyes = shot.look.map(|look| {
			let gaze = Some(GazeSample {
				origin: None,
				direction: to_vec(look),
				target: None,
				confidence: 1.,
				source_index: None,
			});
			EyeMotion {
				tracking_state: TrackingState::Valid,
				confidence: 1.,
				left_gaze: gaze.clone(),
				right_gaze: gaze.clone(),
				combined_gaze: gaze,
				blink_left: None,
				blink_right: None,
			}
		});
		frame.mouth = shot.vowels.map(|vowels| {
			// 合計が 1 を超えると、受け取る側の決まりから外れる。
			let vowels = vowels.map(|v| v.clamp(0., 1.));
			let sum = vowels.iter().sum::<f32>().max(1.);
			MouthMotion {
				origin: MouthOrigin::Voice,
				state: if vowels.iter().any(|v| *v > 0.) {
					MouthState::Active
				} else {
					MouthState::Silent
				},
				vowels: vowels.map(|v| v / sum),
				closed: 0.,
				age_ns: None,
			}
		});
		frame
	}
}

fn hand(shot: &Shot, side: usize) -> Option<HandMotion> {
	let fingers: Vec<_> = DIGITS
		.iter()
		.enumerate()
		.filter_map(|(digit, finger)| {
			let from = FINGERS + side * RIGHT_FINGERS + digit * 3;
			let joints = &shot.joints[from..from + 3];
			// 途中の関節だけが動く時は、根元を伸ばしたままにする。
			let count = joints.iter().rposition(Option::is_some).map_or(0, |n| n + 1);
			let joints: Vec<_> = joints[..count].iter().map(|q| turned(q.unwrap_or(STILL))).collect();
			(!joints.is_empty()).then_some(FingerPose {
				finger: *finger,
				joints,
				confidence: 1.,
			})
		})
		.collect();
	(!fingers.is_empty()).then_some(HandMotion {
		tracking_state: TrackingState::Valid,
		confidence: 1.,
		wrist: None,
		fingers,
	})
}

fn turned(q: Q) -> TransformSample {
	let [x, y, z, w] = unit(q);
	TransformSample {
		translation: None,
		rotation: Some(Quatf { x, y, z, w }),
		scale: None,
		linear_velocity: None,
		angular_velocity: None,
	}
}

fn from_quat(q: Quatf) -> Q {
	unit([q.x, q.y, q.z, q.w])
}

fn to_vec([x, y, z]: V) -> Vec3f {
	Vec3f { x, y, z }
}

/// ARKit の名前は、大文字や接頭辞の違いをそろえる。ほかはそのまま。
pub(crate) fn canonical(name: &str) -> String {
	arkit(name).map_or_else(|| name.to_string(), String::from)
}

pub(crate) fn arkit(name: &str) -> Option<&'static str> {
	let plain = name.strip_prefix("arkit:").unwrap_or(name);
	ARKIT_EXPRESSIONS.into_iter().find(|n| n.eq_ignore_ascii_case(plain))
}
