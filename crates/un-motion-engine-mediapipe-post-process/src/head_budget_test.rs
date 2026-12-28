use super::*;
use std::time::Instant;

#[test]
fn head_filter_preserves_turns_and_resets_on_discontinuity() {
	let mut filter = HeadJitterFilter::default();
	let center = quatf_from_array(IDENTITY_QUAT_ARRAY);
	let small = euler_radians_to_quatf(0.012, -0.012, 0.);
	let turn = euler_radians_to_quatf(-0.35, 0.6, 0.);
	assert_eq!(filter.update(0, center), center);
	let slow = filter.update(100_000_000, small);
	assert!(slow.x > 0.0 && slow.x < small.x && slow.y < 0. && slow.y > small.y);
	assert_eq!(filter.update(200_000_000, turn), turn);
	assert_eq!(filter.update(360_000_000, turn), turn);
	assert_eq!(filter.update(360_000_000, small), small);
	assert_eq!(filter.update(100, center), center);
	assert_eq!(filter.update(160_000_100, small), small);
	filter.apply(&mut UNMotionFrame::new(0), 160_000_101, false);
	assert_eq!(filter.update(160_000_102, center), center);
}

#[test]
#[ignore = "Local BONE output from camera_inference_comparison"]
fn replay_head_jitter() {
	use std::hint::black_box;
	let data = std::fs::read_to_string(std::env::var_os("UNM_HEAD_LOG").unwrap()).unwrap();
	let mut samples = Vec::new();
	for line in data.lines().filter(|l| l.starts_with("BONE ")) {
		let t = line.split_whitespace().nth(1).unwrap().parse::<u64>().unwrap();
		let raw = line.split_once("[[").unwrap().1.split(']').next().unwrap();
		let q: [f32; 4] = raw
			.split(", ")
			.map(|a| a.parse::<f32>().unwrap())
			.collect::<Vec<_>>()
			.try_into()
			.unwrap();
		assert!(q.iter().all(|a| a.is_finite()));
		samples.push((t, quatf_from_array(q)));
	}
	assert!(!samples.is_empty());
	let mut filter = HeadJitterFilter::default();
	for &(t, q) in &samples {
		let r = filter.update(t, q);
		println!("FILTER {t} {:?}", [r.x, r.y, r.z, r.w]);
	}
	let start = Instant::now();
	for _ in 0..3000 {
		let mut filter = HeadJitterFilter::default();
		for &(t, q) in &samples {
			black_box(filter.update(t, q));
		}
	}
	println!("NS {}", start.elapsed().as_nanos() / 3000 / samples.len() as u128);
	// Reuse each measured rotation as the input to the final output stage.
	let mut frame = UNMotionFrame::new(0);
	upsert_body_bone(&mut frame, body_bone_sample(HumanoidBone::Head, IDENTITY_QUAT_ARRAY));
	frame.face = signal_face_motion_from_signals(&[signal_scalar("head.pitch", 0., 1.)]);
	for enabled in [false, true, true, false] {
		let start = Instant::now();
		for _ in 0..2000 {
			let mut filter = HeadJitterFilter::default();
			for &(t, q) in &samples {
				frame.body.as_mut().unwrap().humanoid.as_mut().unwrap().bones[0].transform.rotation = Some(q);
				sync_face_head_rotation_from_body(black_box(&mut frame));
				if enabled {
					filter.apply(black_box(&mut frame), t, true);
				}
				black_box(&frame);
			}
		}
		println!(
			"STAGE {enabled} {:.2}",
			start.elapsed().as_nanos() as f64 / 2000. / samples.len() as f64
		);
	}
}

#[test]
fn jitter_filter_keeps_face_and_bone_together_without_feedback() {
	let mut stable = MotionStabilizer::default();
	let missing = ObservationQuality::new(0.0, "missing");
	let mut step = |ms: u64, angle: f32, source, enabled| {
		let mut frame = UNMotionFrame::new(ms);
		frame.header.capture_timestamp_ns = ms * 1_000_000;
		let rotation = euler_radians_to_quat_array(angle, 0., 0.);
		upsert_body_bone(&mut frame, body_bone_sample(HumanoidBone::Head, rotation));
		frame.face = signal_face_motion_from_signals(&[signal_scalar("head.pitch", 0., 1.)]);
		let quality = ObservationSet {
			head: ObservationQuality::new(1., source),
			arms: [missing; 2],
			left_hand: missing,
			right_hand: missing,
		};
		let rules = MediaPipePostProcessRules {
			limit_rotation_jumps: enabled,
			head_source_switch_blend: false,
			..Default::default()
		};
		stable.apply(&mut frame, &quality, &rules);
		let q = body_bone(&frame, HumanoidBone::Head).unwrap().transform.rotation.unwrap();
		assert_eq!(frame.face.unwrap().head.unwrap().rotation, Some(q));
		assert_eq!(
			stable.head.as_ref().unwrap().bone.as_ref().unwrap().transform.rotation,
			Some(quatf_from_array(rotation))
		);
		q.x
	};
	let raw = canonical_quat_array(euler_radians_to_quat_array(0.01, 0., 0.))[0];
	step(0, 0., "face_landmarks", true);
	let filtered = step(16, 0.01, "face_landmarks", true);
	assert!(filtered > 0. && filtered < raw);
	assert_eq!(step(32, 0.01, "pose_2d", true), raw);
	assert_eq!(step(48, 0., "pose_world", true), 0.);
	assert!(step(64, 0.01, "pose_world", true) < raw);
	assert_eq!(step(80, 0.01, "pose_world", false), raw);
	assert_eq!(step(96, 0., "pose_world", true), 0.);
}
