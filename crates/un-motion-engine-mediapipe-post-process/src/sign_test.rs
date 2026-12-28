use super::*;

const ASPECT: f32 = 16.0 / 9.0;
const STEP: u64 = 33 * MS;

/// 画面の点を、縦を 1 とした長さで置く。本人の左が画面の右。
struct Scene {
	native: NativeMediaPipeOutput,
}

impl Scene {
	/// 正面を向き、`wrists` に両手首がある人。肩幅は 0.4。
	fn new(elbows: [Point; 2], wrists: [Point; 2]) -> Self {
		let mut native = NativeMediaPipeOutput::default();
		native.pose.landmark_count = 33;
		let places = [
			(0, [0.9, 0.3]),
			(7, [0.98, 0.3]),
			(8, [0.82, 0.3]),
			(11, [1.1, 0.6]),
			(12, [0.7, 0.6]),
			(13, elbows[0]),
			(14, elbows[1]),
			(15, wrists[0]),
			(16, wrists[1]),
		];
		for (index, at) in places {
			native.pose.landmarks[index] = point(at);
		}
		Self { native }
	}

	fn hand(mut self, right: bool, points: [Point; HAND_LANDMARK_COUNT]) -> Self {
		let hand = &mut self.native.hands.hands[self.native.hands.hand_count as usize];
		hand.landmarks = points.map(point);
		hand.landmark_count = HAND_LANDMARK_COUNT as u32;
		hand.handedness_is_right = right.into();
		hand.confidence = 0.9;
		self.native.hands.hand_count += 1;
		self
	}
}

fn point([x, y]: Point) -> NativeLandmark {
	NativeLandmark {
		x: x / ASPECT,
		y,
		visibility: 1.0,
		presence: 1.0,
		..NativeLandmark::default()
	}
}

const RESTING: [[Point; 2]; 2] = [[[1.15, 0.85], [0.65, 0.85]], [[1.1, 0.98], [0.7, 0.98]]];

/// `make` へ秒を渡して場面を作り、新しく出た合図を順に集める。
fn play(signs: &mut Signs, from: f32, seconds: f32, mut make: impl FnMut(f32) -> Scene) -> Vec<Sign> {
	let mut out = Vec::new();
	let mut t = 0.0;
	while t < seconds {
		let before = signs.held.map(|h| h.0);
		signs.update(&make(t).native, ASPECT, ((from + t) * 1e9) as u64 + BREAK);
		if let Some((sign, _)) = signs.held
			&& before.is_none()
		{
			out.push(sign);
		}
		t += STEP as f32 * 1e-9;
	}
	out
}

/// 右手 (画面の左側) の半分のハート。`bulge` は人さし指のふくらみ。
fn half_heart(side: f32, bulge: f32, gap: f32) -> [Point; HAND_LANDMARK_COUNT] {
	let at = |x: f32, y: f32| [0.9 + side * (x + gap), 0.7 + y];
	let mut hand = [at(0.09, 0.1); HAND_LANDMARK_COUNT];
	hand[0] = at(0.10, 0.12);
	hand[4] = at(0.01, 0.07);
	hand[5] = at(0.09, 0.01);
	hand[6] = at(0.07, -0.02 - bulge);
	hand[7] = at(0.035, -0.02 - bulge);
	hand[8] = at(0.01, -0.02);
	hand[9] = at(0.10, 0.02);
	hand
}

fn heart_scene(bulge: f32, gap: f32) -> Scene {
	Scene::new([[1.2, 0.95], [0.6, 0.95]], [[1.0, 0.82], [0.8, 0.82]])
		.hand(false, half_heart(1.0, bulge, gap))
		.hand(true, half_heart(-1.0, bulge, gap))
}

/// 開いて上げた右手。`tip` は手首から見た指先の横のずれ。
fn open_hand(wrist: Point, tip: f32) -> [Point; HAND_LANDMARK_COUNT] {
	let mut hand = [wrist; HAND_LANDMARK_COUNT];
	for finger in 0..5 {
		let side = (finger as f32 - 2.0) * 0.022;
		for joint in 0..4 {
			let up = 0.1 + joint as f32 * 0.03;
			hand[1 + finger * 4 + joint] = [wrist[0] + side + tip * up / 0.19, wrist[1] - up];
		}
	}
	hand
}

fn wave(x: f32) -> Scene {
	Scene::new([[1.15, 0.85], [0.5, 0.8]], [[1.1, 0.98], [0.45, 0.6]]).hand(true, open_hand([0.45, 0.6], x))
}

fn clap(gap: f32) -> Scene {
	Scene::new([[1.15, 0.9], [0.65, 0.9]], [[0.9 + gap * 0.5, 0.75], [0.9 - gap * 0.5, 0.75]])
}

fn sway(t: f32, hz: f32) -> f32 {
	(t * hz * std::f32::consts::TAU).sin()
}

#[test]
fn a_held_heart_counts_once_and_can_be_made_again() {
	let mut signs = Signs::default();
	assert_eq!(play(&mut signs, 0.0, 3.0, |_| heart_scene(0.03, 0.0)), [Sign::Heart]);
	assert!(signs.extension().value.contains(r#""name":"heart""#));
	assert!(signs.extension().value.contains(r#""held":true"#));
	assert!(play(&mut signs, 3.0, 1.5, |_| Scene::new(RESTING[0], RESTING[1])).is_empty());
	assert!(signs.extension().value.contains(r#""held":false"#));
	assert_eq!(play(&mut signs, 4.5, 1.0, |_| heart_scene(0.03, 0.0)), [Sign::Heart]);
}

#[test]
fn claps_during_the_rest_do_not_count_afterwards() {
	let quick = |t: f32| clap(0.3 + 0.25 * sway(t, 6.0));
	let mut signs = Signs::default();
	assert_eq!(play(&mut signs, 0.0, 1.0, quick), [Sign::Clap]);
	let mut signs = Signs::default();
	assert_eq!(play(&mut signs, 0.0, 1.0, |_| heart_scene(0.03, 0.0)), [Sign::Heart]);
	play(&mut signs, 1.0, 0.4, |_| Scene::new(RESTING[0], RESTING[1]));
	assert!(signs.held.is_none());
	play(&mut signs, 1.4, 0.45, quick);
	assert!(play(&mut signs, 1.85, 2.0, |_| clap(0.3)).is_empty());
}

#[test]
fn a_heart_survives_a_lost_picture_but_not_a_passing_touch() {
	let mut n = 0;
	let flicker = |_| {
		n += 1;
		if n % 4 == 0 {
			Scene::new(RESTING[0], RESTING[1])
		} else {
			heart_scene(0.03, 0.0)
		}
	};
	assert_eq!(play(&mut Signs::default(), 0.0, 2.0, flicker), [Sign::Heart]);
	assert!(play(&mut Signs::default(), 0.0, 0.3, |_| heart_scene(0.03, 0.0)).is_empty());
}

#[test]
fn straight_fingers_or_open_hands_are_not_a_heart() {
	assert!(play(&mut Signs::default(), 0.0, 2.0, |_| heart_scene(-0.02, 0.0)).is_empty());
	assert!(play(&mut Signs::default(), 0.0, 2.0, |_| heart_scene(0.03, 0.05)).is_empty());
}

#[test]
fn waving_needs_several_swings_of_a_raised_open_hand() {
	assert_eq!(play(&mut Signs::default(), 0.0, 3.0, |t| wave(sway(t, 2.0) * 0.07)), [Sign::Wave]);
	assert!(play(&mut Signs::default(), 0.0, 3.0, |_| wave(0.0)).is_empty());
	assert!(
		play(&mut Signs::default(), 0.0, 3.0, |t| wave(sway(t, 2.0) * 0.02)).is_empty(),
		"手の揺れ"
	);
	assert!(
		play(&mut Signs::default(), 0.0, 6.0, |t| wave(sway(t, 0.4) * 0.07)).is_empty(),
		"ゆっくり"
	);
}

#[test]
fn rocking_the_whole_body_is_not_waving() {
	let rock = |t: f32| {
		let mut scene = wave(0.0);
		let native = &mut scene.native;
		for p in native.pose.landmarks.iter_mut().chain(&mut native.hands.hands[0].landmarks) {
			p.x += sway(t, 2.0) * 0.07 / ASPECT;
		}
		// 体の点は、なめらかにする分だけ遅れて小さく届く。
		for p in &mut native.pose.landmarks {
			p.x += (sway(t - 0.08, 2.0) * 0.05 - sway(t, 2.0) * 0.07) / ASPECT;
		}
		scene
	};
	assert!(play(&mut Signs::default(), 0.0, 3.0, rock).is_empty());
}

#[test]
fn clapping_needs_three_claps_in_front_of_the_body() {
	let beat = |t: f32| 0.24 + sway(t, 3.0) * 0.12;
	assert_eq!(play(&mut Signs::default(), 0.0, 4.0, |t| clap(beat(t))), [Sign::Clap]);
	assert!(play(&mut Signs::default(), 0.0, 3.0, |_| clap(0.12)).is_empty(), "合わせたまま");
	assert!(play(&mut Signs::default(), 0.0, 0.4, |t| clap(beat(t))).is_empty(), "1回だけ");
	assert!(
		play(&mut Signs::default(), 0.0, 3.0, |t| clap(0.6 + sway(t, 3.0) * 0.12)).is_empty(),
		"離れた往復"
	);
}

#[test]
fn arms_make_a_circle_or_a_cross() {
	let circle = |elbow: f32| Scene::new([[0.9 + elbow, 0.35], [0.9 - elbow, 0.35]], [[0.95, 0.08], [0.85, 0.08]]);
	assert_eq!(play(&mut Signs::default(), 0.0, 2.0, |_| circle(0.34)), [Sign::Maru]);
	assert!(play(&mut Signs::default(), 0.0, 2.0, |_| circle(0.2)).is_empty(), "伸び");
	// 指先だけを付けると、手首は離れる。
	let far = |tips: f32| {
		Scene::new([[1.3, 0.4], [0.5, 0.4]], [[1.08, 0.15], [0.72, 0.15]])
			.hand(false, [[0.9 + tips, 0.1]; HAND_LANDMARK_COUNT])
			.hand(true, [[0.9 - tips, 0.1]; HAND_LANDMARK_COUNT])
	};
	assert_eq!(play(&mut Signs::default(), 0.0, 2.0, |_| far(0.02)), [Sign::Maru]);
	assert!(play(&mut Signs::default(), 0.0, 2.0, |_| far(0.1)).is_empty(), "姿勢合わせの U");
	let cross = |wrist: f32| Scene::new([[1.1, 0.9], [0.7, 0.9]], [[0.75, wrist], [1.05, wrist]]);
	assert_eq!(play(&mut Signs::default(), 0.0, 2.0, |_| cross(0.6)), [Sign::Batsu]);
	assert!(play(&mut Signs::default(), 0.0, 2.0, |_| cross(0.86)).is_empty(), "腕組み");
	// 手首どうしを重ねると、読み取った前腕は交わらない。手の先だけが反対側へ出る。
	let stacked = |tips: f32| {
		Scene::new([[1.16, 0.9], [0.64, 0.9]], [[0.91, 0.72], [0.89, 0.7]])
			.hand(false, [[0.9 - tips, 0.57]; HAND_LANDMARK_COUNT])
			.hand(true, [[0.9 + tips, 0.57]; HAND_LANDMARK_COUNT])
	};
	assert_eq!(play(&mut Signs::default(), 0.0, 2.0, |_| stacked(0.16)), [Sign::Batsu]);
	assert!(play(&mut Signs::default(), 0.0, 2.0, |_| stacked(0.0)).is_empty(), "合掌");
	// 交差したまま揺れても、拍手にはならない。
	let shaking = |t: f32| {
		let gap = 0.1 + sway(t, 3.0) * 0.08;
		Scene::new([[1.16, 0.78], [0.64, 0.78]], [[0.9 + gap * 0.5, 0.75], [0.9 - gap * 0.5, 0.75]])
			.hand(false, [[0.74, 0.7]; HAND_LANDMARK_COUNT])
			.hand(true, [[1.06, 0.7]; HAND_LANDMARK_COUNT])
	};
	assert!(play(&mut Signs::default(), 0.0, 3.0, shaking).is_empty());
}

#[test]
fn a_picture_without_a_person_is_quiet() {
	let nobody = || Scene {
		native: NativeMediaPipeOutput::default(),
	};
	let mut signs = Signs::default();
	assert!(play(&mut signs, 0.0, 2.0, |_| nobody()).is_empty());
	assert!(signs.extension().value.contains(r#""name":"""#), "まだ1度も無い時も送る");
}
