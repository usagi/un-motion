//! 2 つの動きの間を取る。

use un_motion_frame::{
	BodyMotion, EyeMotion, FaceMotion, GazeSample, HandMotion, HumanoidPose, MotionSignalValue, Quatf, TransformSample, UNMotionFrame,
	Vec3f,
};

/// `x` が 0 なら `a`、1 なら `b`。片方にしか無い所は、近い方に合わせる。
pub fn mix(a: &UNMotionFrame, b: &UNMotionFrame, x: f32) -> UNMotionFrame {
	let mut out = if x < 0.5 { a.clone() } else { b.clone() };
	both(&mut out.body, &a.body, &b.body, |o, a, b| body(o, a, b, x));
	both(&mut out.face, &a.face, &b.face, |o, a, b| face(o, a, b, x));
	both(&mut out.eyes, &a.eyes, &b.eyes, |o, a, b| eyes(o, a, b, x));
	both(&mut out.left_hand, &a.left_hand, &b.left_hand, |o, a, b| hand(o, a, b, x));
	both(&mut out.right_hand, &a.right_hand, &b.right_hand, |o, a, b| hand(o, a, b, x));
	for signal in &mut out.signals {
		let find = |frame: &UNMotionFrame| frame.signals.iter().find(|s| s.name == signal.name).map(|s| s.value.clone());
		if let (Some(MotionSignalValue::Scalar(a)), Some(MotionSignalValue::Scalar(b))) = (find(a), find(b)) {
			signal.value = MotionSignalValue::Scalar(lerp(a, b, x));
		}
	}
	both(&mut out.mouth, &a.mouth, &b.mouth, |o, a, b| {
		for (o, (a, b)) in o.vowels.iter_mut().zip(a.vowels.iter().zip(&b.vowels)) {
			*o = lerp(*a, *b, x);
		}
		o.closed = lerp(a.closed, b.closed, x);
	});
	out
}

fn both<T>(out: &mut Option<T>, a: &Option<T>, b: &Option<T>, mix: impl FnOnce(&mut T, &T, &T)) {
	if let (Some(out), Some(a), Some(b)) = (out, a, b) {
		mix(out, a, b);
	}
}

fn lerp(a: f32, b: f32, x: f32) -> f32 {
	a + (b - a) * x
}

fn lerp3(a: Vec3f, b: Vec3f, x: f32) -> Vec3f {
	Vec3f {
		x: lerp(a.x, b.x, x),
		y: lerp(a.y, b.y, x),
		z: lerp(a.z, b.z, x),
	}
}

/// 近い方の回り道を通る。
fn turn(a: Quatf, b: Quatf, x: f32) -> Quatf {
	let sign = if a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w < 0. {
		-1.
	} else {
		1.
	};
	let q = [
		lerp(a.x, b.x * sign, x),
		lerp(a.y, b.y * sign, x),
		lerp(a.z, b.z * sign, x),
		lerp(a.w, b.w * sign, x),
	];
	let size = q.iter().map(|v| v * v).sum::<f32>().sqrt();
	if size < 1e-6 {
		return if x < 0.5 { a } else { b };
	}
	Quatf {
		x: q[0] / size,
		y: q[1] / size,
		z: q[2] / size,
		w: q[3] / size,
	}
}

fn transform(out: &mut TransformSample, a: &TransformSample, b: &TransformSample, x: f32) {
	both(&mut out.translation, &a.translation, &b.translation, |o, a, b| {
		*o = lerp3(*a, *b, x)
	});
	both(&mut out.rotation, &a.rotation, &b.rotation, |o, a, b| *o = turn(*a, *b, x));
	both(&mut out.scale, &a.scale, &b.scale, |o, a, b| *o = lerp3(*a, *b, x));
	(out.linear_velocity, out.angular_velocity) = (None, None);
}

fn body(out: &mut BodyMotion, a: &BodyMotion, b: &BodyMotion, x: f32) {
	out.confidence = lerp(a.confidence, b.confidence, x);
	both(&mut out.humanoid, &a.humanoid, &b.humanoid, |o, a, b| {
		both(&mut o.root, &a.root, &b.root, |o, a, b| transform(o, a, b, x));
		for bone in &mut o.bones {
			let find = |pose: &HumanoidPose| pose.bones.iter().find(|other| other.bone == bone.bone).map(|b| b.transform.clone());
			if let (Some(a), Some(b)) = (find(a), find(b)) {
				transform(&mut bone.transform, &a, &b, x);
			}
		}
	});
}

fn face(out: &mut FaceMotion, a: &FaceMotion, b: &FaceMotion, x: f32) {
	out.confidence = lerp(a.confidence, b.confidence, x);
	both(&mut out.head, &a.head, &b.head, |o, a, b| transform(o, a, b, x));
	for expression in &mut out.expressions {
		let find = |face: &FaceMotion| face.expressions.iter().find(|e| e.name == expression.name).map(|e| e.value);
		if let (Some(a), Some(b)) = (find(a), find(b)) {
			expression.value = lerp(a, b, x);
		}
	}
}

fn gaze(out: &mut GazeSample, a: &GazeSample, b: &GazeSample, x: f32) {
	let d = lerp3(a.direction, b.direction, x);
	let size = (d.x * d.x + d.y * d.y + d.z * d.z).sqrt();
	if size > 1e-6 {
		out.direction = Vec3f {
			x: d.x / size,
			y: d.y / size,
			z: d.z / size,
		};
	}
	both(&mut out.origin, &a.origin, &b.origin, |o, a, b| *o = lerp3(*a, *b, x));
	both(&mut out.target, &a.target, &b.target, |o, a, b| *o = lerp3(*a, *b, x));
}

fn eyes(out: &mut EyeMotion, a: &EyeMotion, b: &EyeMotion, x: f32) {
	both(&mut out.left_gaze, &a.left_gaze, &b.left_gaze, |o, a, b| gaze(o, a, b, x));
	both(&mut out.right_gaze, &a.right_gaze, &b.right_gaze, |o, a, b| gaze(o, a, b, x));
	both(&mut out.combined_gaze, &a.combined_gaze, &b.combined_gaze, |o, a, b| {
		gaze(o, a, b, x)
	});
	both(&mut out.blink_left, &a.blink_left, &b.blink_left, |o, a, b| *o = lerp(*a, *b, x));
	both(&mut out.blink_right, &a.blink_right, &b.blink_right, |o, a, b| *o = lerp(*a, *b, x));
}

fn hand(out: &mut HandMotion, a: &HandMotion, b: &HandMotion, x: f32) {
	out.confidence = lerp(a.confidence, b.confidence, x);
	both(&mut out.wrist, &a.wrist, &b.wrist, |o, a, b| transform(o, a, b, x));
	for finger in &mut out.fingers {
		let find = |hand: &HandMotion| hand.fingers.iter().find(|f| f.finger == finger.finger).map(|f| f.joints.clone());
		if let (Some(a), Some(b)) = (find(a), find(b)) {
			for (o, (a, b)) in finger.joints.iter_mut().zip(a.iter().zip(&b)) {
				transform(o, a, b, x);
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use un_motion_frame::{BoneSample, HumanoidBone, SampleState, TrackingState};

	fn posed(degrees: f32, flip: f32) -> UNMotionFrame {
		let half = degrees.to_radians() / 2.;
		let mut frame = UNMotionFrame::new(0);
		frame.body = Some(BodyMotion {
			tracking_state: TrackingState::Valid,
			confidence: 1.,
			humanoid: Some(HumanoidPose {
				root: None,
				bones: vec![BoneSample {
					bone: HumanoidBone::Head,
					transform: TransformSample {
						translation: None,
						rotation: Some(Quatf {
							x: half.sin() * flip,
							y: 0.,
							z: 0.,
							w: half.cos() * flip,
						}),
						scale: None,
						linear_velocity: None,
						angular_velocity: None,
					},
					confidence: 1.,
					source_index: None,
					state: SampleState::Valid,
				}],
			}),
		});
		frame
	}

	#[test]
	fn a_turn_takes_the_short_way() {
		for flip in [1., -1.] {
			let half = mix(&posed(20., 1.), &posed(60., flip), 0.5);
			let q = half.body.unwrap().humanoid.unwrap().bones[0].transform.rotation.unwrap();
			assert!(((2. * q.x.atan2(q.w)).to_degrees().abs() - 40.).abs() < 0.5, "{q:?}");
		}
		assert_eq!(mix(&posed(20., 1.), &UNMotionFrame::new(0), 0.2).body, posed(20., 1.).body);
		assert_eq!(mix(&posed(20., 1.), &UNMotionFrame::new(0), 0.8).body, None);
	}
}
