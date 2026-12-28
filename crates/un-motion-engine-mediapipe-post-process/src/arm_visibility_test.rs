use super::*;
use un_motion_mediapipe_native::{Effort, NativeMediaPipeImageEngine, Parts};

/// 見えている腕を、隠れたと間違えないこと。画像の端や下を塗りつぶして、隠れた様子を作る。
#[test]
fn visible_arms_stay_live_while_others_are_hidden() {
	let misses: Vec<_> = std::thread::scope(|s| {
		["pose-I", "pose-T", "pose-U", "pose-T-wrist-front"]
			.map(|name| s.spawn(move || missed_arms(name)))
			.into_iter()
			.flat_map(|t| t.join().unwrap())
			.collect()
	});
	assert!(misses.is_empty(), "visibility mismatch {misses:?}");
}

fn missed_arms(name: &'static str) -> Vec<(&'static str, u64, &'static str, [bool; 2])> {
	const W: u32 = 768;
	const H: u32 = 1024;
	let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../tests/pose/{name}.png"));
	let fit = image::open(path)
		.unwrap()
		.resize(W, H, image::imageops::FilterType::CatmullRom)
		.to_rgb8();
	let mut picture = image::RgbImage::new(W, H);
	let (x, y) = ((W - fit.width()) / 2, (H - fit.height()) / 2);
	image::imageops::replace(&mut picture, &fit, x.into(), y.into());
	let mut engine = NativeMediaPipeImageEngine::new(Parts { face: true, hands: true }, Effort::FULL);
	let mut config = MediaPipePostProcessConfig {
		input_width: W,
		input_height: H,
		..Default::default()
	};
	config.rules.lost_signal_arms_behavior = "hold".into();
	config.rules.lost_signal_hands_behavior = "hold".into();
	let mut p = MediaPipePostProcessor::new(config);
	let mut reference = p.clone();
	// Fixed masks in the fixture space, independent of model output.
	// U's raised hands remain visible, providing a hand-IK control.
	let margin = match name {
		"pose-I" => 300,
		"pose-U" => 145,
		_ => 200,
	};
	let fingers = match name {
		"pose-I" => 260,
		"pose-U" => 0,
		"pose-T-wrist-front" => 60,
		_ => 90,
	};
	let phases = [
		("clear", 6),
		("left", 10),
		("clear", 6),
		("right", 10),
		("clear", 6),
		("desk", 12),
		("clear", 6),
		("fingers_l", 3),
		("clear", 3),
		("fingers_r", 3),
		("clear", 3),
	];
	let mut misses = Vec::new();
	for (i, mask) in (0..).zip(phases.into_iter().flat_map(|(m, n)| std::iter::repeat_n(m, n))) {
		let mut covered = picture.clone();
		for (x, y, px) in covered.enumerate_pixels_mut() {
			if match mask {
				"fingers_l" => x < fingers,
				"fingers_r" => x >= W - fingers,
				"left" => x < margin,
				"right" => x >= W - margin,
				"desk" => y > 478,
				_ => false,
			} {
				*px = image::Rgb([90; 3]);
			}
		}
		let ns = i * 33_000_000;
		let n = engine
			.process_rgb_frame(&ImageFrame::new_rgb8(i, ns, "test", W, H, covered.into_raw()).unwrap())
			.unwrap();
		let live_arms = |frame: &UNMotionFrame| {
			[HumanoidBone::LeftLowerArm, HumanoidBone::RightLowerArm]
				.map(|bone| body_bone(frame, bone).is_some_and(|b| b.state == SampleState::Valid))
		};
		// Run the same native results through the previous gate without the hand-loss history.
		for arm in &mut reference.arm_history {
			arm.confirmed = None;
			arm.suspect = None;
		}
		let previous = live_arms(&reference.process_native_output_with_sequence(i, ns, &n));
		let live = live_arms(&p.process_native_output_with_sequence(i, ns, &n));
		if mask == "clear" && i > 0 {
			assert_eq!((n.pose.landmark_count, n.face.landmark_count), (33, 478), "{name} {i}");
		}
		let visible = match mask {
			"left" if name != "pose-U" => [true, false],
			"right" if name != "pose-U" => [false, true],
			"desk" if name == "pose-I" => [false, false],
			_ => [true, true],
		};
		if (0..2).any(|j| visible[j] && previous[j] && !live[j]) {
			misses.push((name, i, mask, live));
		}
	}
	misses
}

// Replay the camera probe's image-side pose decisions. Use recorded hand
// quality only for corroboration; do not synthesize unseen hand geometry.
#[test]
#[ignore = "Requires a camera_inference_comparison log with UNM_PROBE_ARM_TRACE"]
fn replay_arm_decisions() {
	let log = std::fs::read_to_string(std::env::var_os("UNM_ARM_TRACE_LOG").unwrap()).unwrap();
	let config = MediaPipePostProcessConfig {
		input_width: 640,
		input_height: 480,
		..Default::default()
	};
	let mut count = 0;
	for (run, group) in log.split("BEGIN ").skip(1).enumerate() {
		let mut history = [ArmHistory::default(), ArmHistory::default()];
		for line in group.lines().filter(|line| line.starts_with("ARM ")) {
			let (prefix, rest) = line.split_once('[').unwrap();
			let mut fields = prefix.split_whitespace().skip(1);
			let ts = fields.next().unwrap().parse::<u64>().unwrap();
			let mut pose = NativePose {
				landmark_count: fields.next().unwrap().parse().unwrap(),
				world_landmark_count: fields.next().unwrap().parse().unwrap(),
				..Default::default()
			};
			let (points, quality) = rest.split_once(']').unwrap();
			let mut values = points.split(", ").map(|v| v.parse::<f32>().unwrap());
			for i in 11..=16 {
				let a = &mut pose.landmarks[i];
				let w = &mut pose.world_landmarks[i];
				for component in [
					&mut a.x,
					&mut a.y,
					&mut a.z,
					&mut a.visibility,
					&mut a.presence,
					&mut w.x,
					&mut w.y,
					&mut w.z,
				] {
					*component = values.next().unwrap();
				}
			}
			for (index, side) in ["left", "right"].into_iter().enumerate() {
				let hand = quality
					.split_once(&format!("{side}_hand="))
					.unwrap()
					.1
					.split_once('(')
					.unwrap()
					.0
					.parse::<f32>()
					.unwrap()
					>= 0.55;
				let mut signals = Vec::new();
				let mut q = push_arm_pose_side_signals(&mut signals, side, &pose, index, &config, history[index].continuing(ts));
				let accepted = history[index].accept_pose(&pose, index, &config, ts, &mut q, hand);
				println!("DECISION {run} {ts} {index} {accepted} {}", q.reason);
				count += 1;
			}
		}
	}
	assert!(count > 0);
}

// Reconstruct only the two arm chains and the hand geometry from the local
// opt-in probe. No camera images, facial landmarks or profiles are required.
#[test]
#[ignore = "Requires UNM_PROBE_ARM_TRACE and UNM_PROBE_HAND_POINTS capture"]
fn replay_arm_handover() {
	replay_arm_trace(true);
}

#[test]
#[ignore = "Diagnostic output for resampled inputs whose history differs from the original capture"]
fn inspect_resampled_arm_trace() {
	replay_arm_trace(false);
}

fn replay_arm_trace(original_timing: bool) {
	let log = std::fs::read_to_string(std::env::var_os("UNM_ARM_TRACE_LOG").unwrap()).unwrap();
	let mut count = 0;
	for (run, group) in log.split("BEGIN ").skip(1).enumerate() {
		let mut processor = MediaPipePostProcessor::new(MediaPipePostProcessConfig {
			input_width: 640,
			input_height: 480,
			arms_ik_enabled: true,
			hands_enabled: true,
			torso_enabled: true,
			..Default::default()
		});
		let mut first = None;
		for line in group.lines().filter(|line| line.starts_with("ARM ")) {
			let (prefix, rest) = line.split_once('[').unwrap();
			let mut fields = prefix.split_whitespace().skip(1);
			let ts = fields.next().unwrap().parse::<u64>().unwrap();
			let elapsed = ts - *first.get_or_insert(ts);
			let mut n = NativeMediaPipeOutput::default();
			n.hands.hand_count = 2;
			let pose = &mut n.pose;
			pose.landmark_count = fields.next().unwrap().parse().unwrap();
			pose.world_landmark_count = fields.next().unwrap().parse().unwrap();
			let (points, quality) = rest.split_once(']').unwrap();
			let mut values = points.split(", ").map(|v| v.parse::<f32>().unwrap());
			for i in 11..=16 {
				let a = &mut pose.landmarks[i];
				let w = &mut pose.world_landmarks[i];
				for component in [
					&mut a.x,
					&mut a.y,
					&mut a.z,
					&mut a.visibility,
					&mut a.presence,
					&mut w.x,
					&mut w.y,
					&mut w.z,
				] {
					*component = values.next().unwrap();
				}
			}
			for hand in &mut n.hands.hands {
				hand.landmark_count = values.next().unwrap() as u32;
				values.next().unwrap();
				values.next().unwrap();
				hand.handedness_is_right = values.next().unwrap() as u8;
			}
			for hand in &mut n.hands.hands {
				hand.world_landmark_count = values.next().unwrap() as u32;
				hand.handedness_score = values.next().unwrap();
				hand.confidence = values.next().unwrap();
				for pt in hand
					.landmarks
					.iter_mut()
					.take(hand.landmark_count as usize)
					.chain(hand.world_landmarks.iter_mut().take(hand.world_landmark_count as usize))
				{
					pt.x = values.next().unwrap();
					pt.y = values.next().unwrap();
					pt.z = values.next().unwrap();
				}
			}
			assert!(values.next().is_none());
			let frame = processor.process_native_output_with_sequence(count, ts, &n);
			let note = frame.metadata.notes.iter().find(|s| s.starts_with("mediapipe.quality")).unwrap();
			for (side, bones) in [
				(
					"left",
					[HumanoidBone::LeftUpperArm, HumanoidBone::LeftLowerArm, HumanoidBone::LeftHand],
				),
				(
					"right",
					[HumanoidBone::RightUpperArm, HumanoidBone::RightLowerArm, HumanoidBone::RightHand],
				),
			] {
				let key = format!("{side}_arm=");
				let arm = note.split_once(&key).unwrap().1.split_whitespace().next().unwrap();
				if original_timing {
					assert_eq!(arm, quality.split_once(&key).unwrap().1.split_whitespace().next().unwrap());
				}
				let q = bones.map(|bone| {
					body_bone(&frame, bone)
						.filter(|b| b.state == SampleState::Valid)
						.and_then(|b| b.transform.rotation.as_ref())
						.map(|r| [r.x, r.y, r.z, r.w])
						.unwrap_or([f32::NAN; 4])
				});
				println!("SWITCH {run} {elapsed} {side} {arm} {q:?}");
			}
			count += 1;
		}
	}
	assert!(count > 0);
}
#[test]
fn arm_source_limits_reset_on_loss_sparse_input_and_clock_reset() {
	let mut state = None;
	let mut sample = |ms: u64, reason| {
		ArmSourceState::update(
			&mut state,
			&ObservationQuality::new(if reason == "missing" { 0.0 } else { 0.7 }, reason),
			ms * 1_000_000,
		)
	};
	assert_eq!(sample(0, "pose_chain"), 1.0);
	assert_eq!(sample(15, "hand_ik"), 0.25);
	assert_eq!(sample(35, "hand_ik"), 0.3125);
	assert_eq!(sample(65, "hand_ik"), 0.625);
	assert_eq!(sample(80, "pose_chain"), 0.25);
	assert_eq!(sample(90, "missing"), 1.0);
	assert_eq!(sample(105, "hand_ik"), 1.0);
	assert_eq!(sample(220, "pose_chain"), 1.0);
	assert_eq!(sample(0, "hand_ik"), 1.0);
	assert_eq!(sample(0, "pose_chain"), 1.0);
}

#[test]
fn arm_switch_eases_only_the_changed_side_and_respects_rules() {
	let exercise = |ease, side, source| {
		let mut stab = MotionStabilizer::default();
		let rules = MediaPipePostProcessRules {
			ease_recovery: ease,
			..Default::default()
		};
		let mut step = |side: HandSide, reason, ms: u64, rot| {
			let mut frame = UNMotionFrame::new(ms);
			let bone = side.upper_arm_bone();
			upsert_body_bone(&mut frame, body_bone_sample(bone, rot));
			stab.apply_arm(&mut frame, &ObservationQuality::new(0.7, reason), ms * 1_000_000, side, &rules);
			body_bone(&frame, bone).unwrap().transform.rotation.unwrap().z.abs()
		};
		for s in [HandSide::Left, HandSide::Right] {
			step(s, "pose_chain", 0, IDENTITY_QUAT_ARRAY);
		}
		let target = [0.0, 0.0, 0.6, 0.8];
		let changed = step(side, source, 16, target);
		let other = step(
			if side == HandSide::Left { HandSide::Right } else { HandSide::Left },
			"pose_chain",
			16,
			target,
		);
		for i in 2..=16 {
			step(side, source, 16 * i, target);
		}
		let settled = step(side, source, 272, target);
		assert!((settled - 0.6).abs() < 1e-4);
		(changed, other)
	};
	for side in [HandSide::Left, HandSide::Right] {
		let (changed, other) = exercise(true, side, "hand_ik");
		assert!(changed > 0.0 && changed < other * 0.4);
		assert_eq!(exercise(false, side, "hand_ik"), (other, other));
		assert_eq!(exercise(true, side, "pose_chain"), (other, other));
	}
}

#[test]
fn slow_arm_stream_eases_switches_without_bridging_gaps() {
	let mut state = None;
	let mut step = |ms: u64, reason| ArmSourceState::update(&mut state, &ObservationQuality::new(0.7, reason), ms * 1_000_000);
	assert_eq!(step(0, "pose_chain"), 1.0);
	assert_eq!(step(96, "pose_chain"), 1.0);
	assert_eq!(step(196, "hand_ik"), 0.625);
	assert_eq!(step(308, "pose_chain"), 0.7);
	assert_eq!(step(388, "hand_ik"), 0.5);
	assert_eq!(step(488, "hand_ik"), 1.0);
	assert_eq!(step(648, "pose_chain"), 1.0);
	assert_eq!(step(748, "hand_ik"), 1.0);
	assert_eq!(step(848, "missing"), 1.0);
	assert_eq!(step(948, "pose_chain"), 1.0);
	assert_eq!(step(1048, "hand_ik"), 1.0);
}
