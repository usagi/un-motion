use super::*;
use crate::{
	moves::{BODY, FINGERS, HAND, HEAD, HIPS, JOINTS, LOWER_ARM, RIGHT, SPINE, Shot, UPPER_ARM, UPPER_LEG},
	quat::{Q, STILL, V, about, mul, sub, turn},
};

/// 体じゅうを少しずつ違う向きへ動かす。
pub(crate) fn dance() -> Moves {
	let mut moves = Moves {
		rate: 60.,
		faces: [
			"eyeBlinkLeft",
			"eyeBlinkRight",
			"jawOpen",
			"mouthSmileLeft",
			"vrm1:happy",
			"vrm1:own",
		]
		.map(String::from)
		.into(),
		..Moves::default()
	};
	for n in 0..=90 {
		let t = n as f32 / 60.;
		let mut shot = Shot::default();
		for (joint, q) in shot.joints.iter_mut().enumerate() {
			let size = if joint >= FINGERS { 0.4 } else { 0.5 };
			let wave = |k: f32| (t * (2. + k) + joint as f32 * (0.7 + k)).sin() * size;
			*q = Some(mul(about(2, wave(0.)), mul(about(1, wave(0.3)), about(0, wave(0.6) * 0.5))));
		}
		// 腕は、体の横に下ろした姿勢から大きく上げる。
		for (side, sign) in [(0, 1.), (RIGHT, -1.)] {
			shot.joints[UPPER_ARM + side] = Some(mul(about(2, sign * (1.2 - t)), about(0, t - 0.7)));
		}
		shot.place = Some([0.1 * t, 0.05 * (t * 3.).sin(), -0.2 * t]);
		shot.look = Some(crate::quat::normal([0.3 * t, 0.2 - 0.1 * t, 1.]));
		shot.faces = vec![t / 1.5, 1. - t / 1.5, 0.5, t / 3., 0.25, 0.75];
		moves.shots.push(shot);
	}
	moves
}

/// 向きの違い（度）。
pub(crate) fn apart(a: Q, b: Q) -> f32 {
	let dot: f32 = a.iter().zip(&b).map(|(a, b)| a * b).sum();
	(2. * dot.abs().min(1.).acos()).to_degrees()
}

/// 腰からの、体の骨の位置。
fn places(shot: &Shot) -> [V; JOINTS] {
	let mut world = [([0.; 3], STILL); JOINTS];
	for (n, joint) in BODY.iter().enumerate() {
		let (at, q) = joint.parent.map_or(([0.; 3], STILL), |p| world[p]);
		let own = if n == HIPS { [0.; 3] } else { joint.at };
		world[n] = (crate::quat::add(at, turn(q, own)), mul(q, shot.joints[n].unwrap_or(STILL)));
	}
	world.map(|w| w.0)
}

fn same(a: &Moves, b: &Moves, degrees: f32) {
	assert_eq!(a.shots.len(), b.shots.len());
	for (n, (a, b)) in a.shots.iter().zip(&b.shots).enumerate() {
		for joint in 0..JOINTS {
			let (p, q) = (a.joints[joint].unwrap(), b.joints[joint].unwrap());
			assert!(apart(p, q) < degrees, "{n} {}: {p:?} {q:?}", BODY[joint].vrm);
		}
		let (p, q) = (a.place.unwrap(), b.place.unwrap());
		assert!(crate::quat::length(sub(p, q)) < 2e-3, "{n}: {p:?} {q:?}");
	}
}

#[test]
fn gltf_keeps_the_body_the_face_and_the_eyes() {
	let moves = dance();
	let bytes = Kind::Vrma.write(&moves).unwrap();
	let back = Kind::Glb.read(&bytes).unwrap();
	same(&moves, &back, 0.1);
	for (a, b) in moves.shots.iter().zip(&back.shots) {
		assert!(crate::quat::length(sub(a.look.unwrap(), b.look.unwrap())) < 1e-3);
		for (n, name) in moves.faces.iter().enumerate() {
			let at = back
				.faces
				.iter()
				.position(|f| f == name)
				.unwrap_or_else(|| panic!("{name}: {:?}", back.faces));
			assert!((a.faces[n] - b.faces[at]).abs() < 1e-4, "{name}");
		}
	}
	assert_eq!(back.faces.len(), moves.faces.len());
}

#[test]
fn bvh_keeps_the_body() {
	let moves = dance();
	let bytes = Kind::Bvh.write(&moves).unwrap();
	same(&moves, &Kind::Bvh.read(&bytes).unwrap(), 0.1);
}

/// 上下が Z で、腕を下ろし、名前も大きさも違う骨組み。
const OTHER: &str = "HIERARCHY
ROOT Hips
{
 OFFSET 0 0 0
 CHANNELS 6 Xposition Yposition Zposition Zrotation Yrotation Xrotation
 JOINT Chest
 {
  OFFSET 0 0 10
  CHANNELS 3 Zrotation Yrotation Xrotation
  JOINT LeftCollar
  {
   OFFSET 2 0 20
   CHANNELS 3 Zrotation Yrotation Xrotation
   JOINT LeftShoulder
   {
    OFFSET 10 0 0
    CHANNELS 3 Zrotation Yrotation Xrotation
    JOINT LeftElbow
    {
     OFFSET 0 0 -20
     CHANNELS 3 Zrotation Yrotation Xrotation
     JOINT LeftWrist
     {
      OFFSET 0 0 -20
      CHANNELS 3 Zrotation Yrotation Xrotation
      End Site
      {
       OFFSET 0 0 -5
      }
     }
    }
   }
  }
  JOINT Neck
  {
   OFFSET 0 0 25
   CHANNELS 3 Zrotation Yrotation Xrotation
   JOINT Head
   {
    OFFSET 0 0 5
    CHANNELS 3 Zrotation Yrotation Xrotation
    End Site
    {
     OFFSET 0 0 10
    }
   }
  }
 }
 JOINT LeftHip
 {
  OFFSET 8 0 0
  CHANNELS 3 Zrotation Yrotation Xrotation
  JOINT LeftKnee
  {
   OFFSET 0 0 -41
   CHANNELS 3 Zrotation Yrotation Xrotation
   JOINT LeftAnkle
   {
    OFFSET 0 0 -41
    CHANNELS 3 Zrotation Yrotation Xrotation
    End Site
    {
     OFFSET 0 -5 0
    }
   }
  }
 }
 JOINT RightHip
 {
  OFFSET -8 0 0
  CHANNELS 3 Zrotation Yrotation Xrotation
 }
}
MOTION
Frames: 2
Frame Time: 0.1
";

#[test]
fn a_skeleton_of_another_app_is_understood() {
	// 腕を真横へ上げ、頭を本人の左へ 30 度向け、ひざを曲げる。2 コマ目で前へ 10、上へ 5 進む。
	let zero = |n: usize| "0 ".repeat(n);
	let mut frame = String::new();
	frame += &zero(3 + 3); // Chest, Collar
	frame += "0 -90 0 "; // 肩
	frame += &zero(6 + 3); // 肘、手首、首
	frame += "30 0 0 "; // 頭
	frame += &zero(3);
	frame += "0 0 60 "; // ひざ
	frame += &zero(6);
	let text = format!("{OTHER}3 4 82 0 0 0 {frame}\n3 -6 87 0 0 0 {frame}\n");
	let moves = Kind::Bvh.read(text.as_bytes()).unwrap();
	let shot = &moves.shots[1];
	let expect = |joint: usize, q: Q| {
		let got = shot.joints[joint].unwrap_or_else(|| panic!("{} is missing", BODY[joint].vrm));
		assert!(apart(got, q) < 0.1, "{}: {got:?} {q:?}", BODY[joint].vrm);
	};
	expect(HIPS, STILL);
	expect(SPINE, STILL);
	expect(UPPER_ARM, STILL);
	expect(LOWER_ARM, STILL);
	expect(HAND, STILL);
	expect(HEAD, about(1, -30_f32.to_radians()));
	expect(UPPER_LEG, STILL);
	// 足首が後ろへ上がる。
	let at = places(shot);
	let shin = sub(at[UPPER_LEG + 2], at[UPPER_LEG + 1]);
	assert!(shin[2] < -0.25 && shin[1] < 0., "{shin:?}");
	assert!((moves.rate, moves.shots.len()) == (10., 2));
	let [x, y, z] = shot.place.unwrap();
	assert!(
		x.abs() < 1e-3 && (y - 0.05).abs() < 1e-3 && (z - 0.1).abs() < 1e-3,
		"{:?}",
		shot.place
	);
	assert!(shot.joints[UPPER_ARM + RIGHT].is_none());
}

#[test]
fn a_recording_becomes_a_file_and_comes_back() {
	let dir = std::env::temp_dir().join(format!("un-motion-exchange-{}", std::process::id()));
	std::fs::create_dir_all(&dir).unwrap();
	let moves = dance();
	let mut clip = moves.clone().into_clip().unwrap();
	for kind in Kind::ALL {
		let path = dir.join("motion").with_extension(kind.extension());
		save(&mut clip, 500_000_000, None, &path).unwrap();
		let back = Clip::open(&path).unwrap();
		assert!(
			back.as_sent() && back.length().abs_diff(1_000_000_000) < 10_000,
			"{kind:?} {}",
			back.length()
		);
		assert!(crate::clip::is_as_sent(&path).unwrap());
	}
	assert_eq!(std::fs::read_dir(&dir).unwrap().count(), Kind::ALL.len());
	std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn broken_files_are_refused_without_a_crash() {
	let moves = dance();
	for kind in Kind::ALL {
		let bytes = kind.write(&moves).unwrap();
		assert!(kind.read(b"").is_err() && kind.read(b"hello").is_err());
		for cut in [10, 20, 100, 1000, bytes.len() / 2] {
			let _ = kind.read(&bytes[..cut]);
		}
		let head = bytes.len().min(12_000);
		for at in (0..head).step_by(211) {
			let mut broken = bytes.clone();
			broken[at] = b'9';
			let _ = kind.read(&broken);
		}
	}
}

#[test]
fn unity_keeps_where_the_hands_and_feet_are() {
	let moves = dance();
	let back = Kind::Anim.read(&Kind::Anim.write(&moves).unwrap()).unwrap();
	assert_eq!(moves.shots.len(), back.shots.len());
	let whole = |shot: &Shot, joint: usize| {
		let mut q = shot.joints[joint].unwrap();
		let mut at = joint;
		while let Some(p) = BODY[at].parent {
			q = mul(shot.joints[p].unwrap(), q);
			at = p;
		}
		q
	};
	for (n, (a, b)) in moves.shots.iter().zip(&back.shots).enumerate() {
		let (p, q) = (places(a), places(b));
		for joint in 0..FINGERS {
			let far = crate::quat::length(sub(p[joint], q[joint]));
			assert!(far < 0.012, "{n} {}: {far}", BODY[joint].vrm);
		}
		for joint in [HIPS, HEAD, HAND, HAND + RIGHT] {
			let turned = apart(whole(a, joint), whole(b, joint));
			assert!(turned < 1.5, "{n} {}: {turned}", BODY[joint].vrm);
		}
		let (p, q) = (a.place.unwrap(), b.place.unwrap());
		assert!(crate::quat::length(sub(p, q)) < 3e-3, "{n}: {p:?} {q:?}");
		assert!(crate::quat::length(sub(a.look.unwrap(), b.look.unwrap())) < 5e-3);
		assert!((a.faces[2] - b.faces[2]).abs() < 2e-3);
	}
}

/// Unity 2022.3 で、同じ棒人間から測った値。
#[test]
fn the_values_are_the_ones_unity_gives() {
	let mut moves = Moves {
		rate: 60.,
		..Moves::default()
	};
	let bent = |joint: usize, axis: usize| {
		let mut shot = Shot {
			joints: [Some(STILL); JOINTS],
			..Shot::default()
		};
		shot.joints[joint] = Some(about(axis, 20_f32.to_radians()));
		shot
	};
	moves.shots = vec![bent(HIPS, 0), bent(UPPER_ARM, 2), bent(LOWER_ARM, 1), bent(HEAD, 1)];
	moves.shots[0].joints[HIPS] = Some(STILL);
	let text = String::from_utf8(Kind::Anim.write(&moves).unwrap()).unwrap();
	let values = |name: &str| -> Vec<(f32, f32)> {
		let end = text.find(&format!("attribute: {name}\n")).unwrap_or_else(|| panic!("{name}"));
		let start = text[..end].rfind("- curve:").unwrap();
		let find = |key: &str| {
			let lines = text[start..end].lines().filter_map(move |l| l.trim().strip_prefix(key));
			lines.map(|v| v.trim().parse::<f32>().unwrap()).collect::<Vec<_>>()
		};
		find("time:").into_iter().zip(find("value:")).collect()
	};
	let expect = |name: &str, shot: usize, value: f32| {
		let found = values(name);
		let got = found
			.iter()
			.find(|(t, _)| (t * 60. - shot as f32).abs() < 0.1)
			.map_or_else(|| found[0].1, |v| v.1);
		assert!((got - value).abs() < 2e-3, "{name} {shot}: {got} {value}");
	};
	expect("RootT.y", 0, 1.);
	expect("RootT.x", 0, 0.0023);
	expect("RootQ.w", 0, 1.);
	expect("Left Arm Down-Up", 0, 0.4);
	expect("Left Arm Front-Back", 0, 0.3);
	expect("Left Forearm Stretch", 0, 1.);
	expect("Left Lower Leg Stretch", 0, 1.);
	expect("Left Arm Down-Up", 1, 0.187);
	expect("Left Arm Front-Back", 1, 0.291);
	expect("Left Arm Twist In-Out", 1, 0.057);
	expect("Left Forearm Stretch", 2, 0.75);
	expect("Head Turn Left-Right", 3, 0.5);
}

#[test]
fn a_single_pose_is_held() {
	let mut moves = dance();
	moves.shots.truncate(1);
	for kind in Kind::ALL {
		let clip = kind.read(&kind.write(&moves).unwrap()).unwrap().into_clip().unwrap();
		assert_eq!(clip.length(), 1_000_000_000, "{kind:?}");
	}
}

#[test]
fn saving_leaves_other_files_alone_and_refuses_an_empty_part() {
	let dir = std::env::temp_dir().join(format!("un-motion-part-{}", std::process::id()));
	std::fs::create_dir_all(&dir).unwrap();
	std::fs::write(dir.join("a.part"), "mine").unwrap();
	let mut clip = dance().into_clip().unwrap();
	for kind in Kind::ALL {
		let path = dir.join("a").with_extension(kind.extension());
		save(&mut clip, 0, None, &path).unwrap();
		assert!(save(&mut clip, 9_000_000_000, None, &path).is_err());
	}
	assert_eq!(std::fs::read(dir.join("a.part")).unwrap(), b"mine");
	assert_eq!(std::fs::read_dir(&dir).unwrap().count(), Kind::ALL.len() + 1);
	std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn no_length_loses_its_last_frame() {
	let full = dance();
	for count in 2..60 {
		let mut moves = full.clone();
		moves.shots.truncate(count);
		for kind in Kind::ALL {
			let back = kind.read(&kind.write(&moves).unwrap()).unwrap();
			assert_eq!(back.shots.len(), count, "{kind:?}");
		}
	}
}

#[test]
fn a_half_turn_does_not_break_the_unity_curves() {
	let mut moves = dance();
	moves.shots[3].joints[HAND + RIGHT] = Some([0., 1., 0., 0.]);
	moves.shots[5].joints[HAND + RIGHT] = Some([0., 0., 1., 0.]);
	let text = String::from_utf8(Kind::Anim.write(&moves).unwrap()).unwrap();
	assert!(!text.contains("NaN") && !text.contains("inf"));
}

#[test]
fn hostile_sizes_are_refused() {
	let glb = |view: &str, accessor: &str| {
		let mut doc = format!(
			r#"{{"asset":{{"version":"2.0"}},"nodes":[{{"name":"hips"}}],"buffers":[{{"byteLength":16}}],"bufferViews":[{{"buffer":0{view}}}],"accessors":[{{"bufferView":0,"componentType":5126{accessor}}}],"animations":[{{"channels":[{{"sampler":0,"target":{{"node":0,"path":"rotation"}}}}],"samplers":[{{"input":0,"output":0}}]}}]}}"#
		);
		while doc.len() % 4 != 0 {
			doc.push(' ');
		}
		let mut out = b"glTF\x02\0\0\0\0\0\0\0".to_vec();
		out.extend((doc.len() as u32).to_le_bytes());
		out.extend(b"JSON");
		out.extend(doc.as_bytes());
		out.extend(16_u32.to_le_bytes());
		out.extend(b"BIN\0");
		out.extend([0; 16]);
		out
	};
	for file in [
		glb(r#","byteStride":0"#, r#","count":1000000000,"type":"SCALAR""#),
		glb(r#","byteOffset":18446744073709551615"#, r#","count":1,"type":"SCALAR""#),
	] {
		let err = Kind::Glb.read(&file).err().unwrap();
		assert!(format!("{err:#}").contains("the file is broken"), "{err:#}");
	}
}

#[test]
fn a_mix_of_bone_names_keeps_every_bone() {
	let bytes = Kind::Bvh.write(&dance()).unwrap();
	let text = String::from_utf8(bytes).unwrap();
	let low = text.to_ascii_lowercase();
	let at = low.find("leftlowerarm").unwrap();
	let mixed = format!("{}LeftForeArm{}", &text[..at], &text[at + "leftlowerarm".len()..]);
	let (a, b) = (Kind::Bvh.read(text.as_bytes()).unwrap(), Kind::Bvh.read(mixed.as_bytes()).unwrap());
	same(&a, &b, 0.2);
	assert!(b.shots[0].joints[LOWER_ARM].is_some());
}

#[test]
fn a_finger_moved_only_in_the_middle_is_kept() {
	let mut moves = dance();
	for shot in &mut moves.shots {
		shot.joints[FINGERS + 3] = None;
	}
	let mut clip = moves.clone().into_clip().unwrap();
	let back = Moves::from_clip(&mut clip, 0, 0).unwrap();
	assert_eq!(back.shots[0].joints[FINGERS + 3], Some(STILL));
	assert!(
		apart(
			back.shots[0].joints[FINGERS + 4].unwrap(),
			moves.shots[0].joints[FINGERS + 4].unwrap()
		) < 0.1
	);
}

#[test]
fn a_crouch_told_by_the_hips_moves_the_body() {
	use un_motion_frame::{
		BodyMotion, BoneSample, HumanoidBone, HumanoidPose, LengthUnit, SampleState, TrackingState, TransformSample, Vec3f,
	};
	let mut writer = crate::clip::ClipWriter::new(Vec::new(), true).unwrap();
	for (n, y) in [0.9, 0.5].into_iter().enumerate() {
		let mut frame = un_motion_frame::UNMotionFrame::new(0);
		frame.header.length_unit = LengthUnit::Meter;
		let transform = TransformSample {
			translation: Some(Vec3f { x: 0., y, z: 0. }),
			rotation: Some(un_motion_frame::Quatf {
				x: 0.,
				y: 0.,
				z: 0.,
				w: 1.,
			}),
			scale: None,
			linear_velocity: None,
			angular_velocity: None,
		};
		frame.body = Some(BodyMotion {
			tracking_state: TrackingState::Valid,
			confidence: 1.,
			humanoid: Some(HumanoidPose {
				root: None,
				bones: vec![BoneSample {
					bone: HumanoidBone::Hips,
					transform,
					confidence: 1.,
					source_index: None,
					state: SampleState::Valid,
				}],
			}),
		});
		writer.write(n as u64 * 1_000_000_000, &frame).unwrap();
	}
	let mut clip = Clip::read(&writer.finish().unwrap()[..]).unwrap();
	let moves = Moves::from_clip(&mut clip, 0, 1_000_000_000).unwrap();
	let y = |n: usize| moves.shots[n].place.unwrap()[1];
	assert!(y(0).abs() < 1e-6 && (y(60) + 0.4).abs() < 1e-3, "{} {}", y(0), y(60));
}
