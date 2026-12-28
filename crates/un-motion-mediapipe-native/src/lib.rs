//! MediaPipe の全身モデル(holistic_landmarker)を、Rust だけで動かす。
//!
//! モデルはプログラムに入っている。ほかの DLL もファイルも要らない。
mod bundle;
mod holistic;
mod kernel;
mod net;
mod pacer;
mod tflite;

pub use kernel::Level;
pub use pacer::LiveInferencePacer;

use un_motion_interfaces::{ImageFrame, PixelFormat};

pub const POSE_LANDMARK_COUNT: usize = 33;
pub const HAND_LANDMARK_COUNT: usize = 21;
pub const FACE_LANDMARK_COUNT: usize = 478;
pub const MAX_FACE_BLENDSHAPES: usize = BLENDSHAPE_NAMES.len();
pub const MAX_HANDS: usize = 2;

#[rustfmt::skip]
const BLENDSHAPE_NAMES: [&str; 52] = [
	"_neutral", "browDownLeft", "browDownRight", "browInnerUp", "browOuterUpLeft", "browOuterUpRight", "cheekPuff",
	"cheekSquintLeft", "cheekSquintRight", "eyeBlinkLeft", "eyeBlinkRight", "eyeLookDownLeft", "eyeLookDownRight",
	"eyeLookInLeft", "eyeLookInRight", "eyeLookOutLeft", "eyeLookOutRight", "eyeLookUpLeft", "eyeLookUpRight",
	"eyeSquintLeft", "eyeSquintRight", "eyeWideLeft", "eyeWideRight", "jawForward", "jawLeft", "jawOpen", "jawRight",
	"mouthClose", "mouthDimpleLeft", "mouthDimpleRight", "mouthFrownLeft", "mouthFrownRight", "mouthFunnel", "mouthLeft",
	"mouthLowerDownLeft", "mouthLowerDownRight", "mouthPressLeft", "mouthPressRight", "mouthPucker", "mouthRight",
	"mouthRollLower", "mouthRollUpper", "mouthShrugLower", "mouthShrugUpper", "mouthSmileLeft", "mouthSmileRight",
	"mouthStretchLeft", "mouthStretchRight", "mouthUpperUpLeft", "mouthUpperUpRight", "noseSneerLeft", "noseSneerRight",
];

/// x と y は画像の幅と高さを 1 とした位置。`world` の付く物は、腰の真ん中からのメートル。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NativeLandmark {
	pub x: f32,
	pub y: f32,
	pub z: f32,
	pub visibility: f32,
	pub presence: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativePose {
	pub landmarks: [NativeLandmark; POSE_LANDMARK_COUNT],
	pub world_landmarks: [NativeLandmark; POSE_LANDMARK_COUNT],
	pub landmark_count: u32,
	pub world_landmark_count: u32,
	pub confidence: f32,
}

impl Default for NativePose {
	fn default() -> Self {
		Self {
			landmarks: [NativeLandmark::default(); POSE_LANDMARK_COUNT],
			world_landmarks: [NativeLandmark::default(); POSE_LANDMARK_COUNT],
			landmark_count: 0,
			world_landmark_count: 0,
			confidence: 0.0,
		}
	}
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeHand {
	pub landmarks: [NativeLandmark; HAND_LANDMARK_COUNT],
	pub world_landmarks: [NativeLandmark; HAND_LANDMARK_COUNT],
	pub landmark_count: u32,
	pub world_landmark_count: u32,
	pub handedness_score: f32,
	/// 0 は左、1 は右、255 は不明。
	pub handedness_is_right: u8,
	pub confidence: f32,
}

impl Default for NativeHand {
	fn default() -> Self {
		Self {
			landmarks: [NativeLandmark::default(); HAND_LANDMARK_COUNT],
			world_landmarks: [NativeLandmark::default(); HAND_LANDMARK_COUNT],
			landmark_count: 0,
			world_landmark_count: 0,
			handedness_score: 0.0,
			handedness_is_right: 255,
			confidence: 0.0,
		}
	}
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NativeHands {
	pub hands: [NativeHand; MAX_HANDS],
	pub hand_count: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NativeFaceBlendshape {
	pub name: &'static str,
	pub score: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeFace {
	pub landmarks: [NativeLandmark; FACE_LANDMARK_COUNT],
	pub landmark_count: u32,
	pub confidence: f32,
	pub blendshapes: [NativeFaceBlendshape; MAX_FACE_BLENDSHAPES],
	pub blendshape_count: u32,
}

impl Default for NativeFace {
	fn default() -> Self {
		Self {
			landmarks: [NativeLandmark::default(); FACE_LANDMARK_COUNT],
			landmark_count: 0,
			confidence: 0.0,
			blendshapes: [NativeFaceBlendshape::default(); MAX_FACE_BLENDSHAPES],
			blendshape_count: 0,
		}
	}
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NativeMediaPipeOutput {
	pub pose: NativePose,
	pub hands: NativeHands,
	pub face: NativeFace,
}

/// 体のほかに読む所。体は、顔と手を探す手がかりになるので、いつも読む。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parts {
	pub face: bool,
	pub hands: bool,
}

/// 計算の仕方。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Effort {
	/// 顔と両手を同時に計算する。速いが、CPU を3つまで使う。結果は変わらない。
	pub together: bool,
	/// 手のまわりの絵が変わらない間は、前の答えを使う。
	pub reuse_still_hands: bool,
}

impl Effort {
	/// 毎回すべてを、同時に計算する。
	pub const FULL: Self = Self {
		together: true,
		reuse_still_hands: false,
	};
}

/// 1枚の画像を、体、顔と両手の順に読む。
pub struct NativeMediaPipeImageEngine {
	body: BodyStage,
	details: DetailStage,
}

/// 前半。体を読む。
pub struct BodyStage {
	body: holistic::Body,
	last_us: i64,
}

/// 前半の結果。後半へそのまま渡す。
pub struct FoundBody(Option<holistic::BodyOut>);

/// 後半。顔と両手を読む。
pub struct DetailStage(holistic::Details);

impl NativeMediaPipeImageEngine {
	pub fn new(parts: Parts, effort: Effort) -> Self {
		Self::with_level(parts, effort, Level::usable()[0])
	}

	fn with_level(parts: Parts, effort: Effort, level: Level) -> Self {
		Self {
			body: BodyStage {
				body: holistic::Body::new(level),
				last_us: -1,
			},
			details: DetailStage(holistic::Details::new(parts, effort, level)),
		}
	}

	/// 前半と後半を、別のスレッドで動かせるように分ける。後半は前の画像の体を待たないので、
	/// 次の画像の前半と重ねてよい。結果は変わらない。
	pub fn into_stages(self) -> (BodyStage, DetailStage) {
		(self.body, self.details)
	}

	/// 前の画像の続きとして読む。
	pub fn process_rgb_frame(&mut self, frame: &ImageFrame) -> anyhow::Result<Box<NativeMediaPipeOutput>> {
		let body = self.body.read(frame)?;
		self.details.read(frame, body)
	}
}

fn rgb(frame: &ImageFrame) -> anyhow::Result<holistic::Image<'_>> {
	if frame.pixel_format != PixelFormat::Rgb8 {
		anyhow::bail!("MediaPipe Native requires an Rgb8 ImageFrame");
	}
	let (w, h, stride) = (frame.width as usize, frame.height as usize, frame.stride_bytes as usize);
	if w == 0 || h == 0 || stride < w * 3 {
		anyhow::bail!("ImageFrame must have non-zero dimensions and a stride of at least width * 3");
	}
	if frame.data.len() / stride < h {
		anyhow::bail!("ImageFrame data is shorter than stride * height");
	}
	Ok(holistic::Image {
		rgb: &frame.data,
		w,
		h,
		stride,
	})
}

impl BodyStage {
	/// 前の画像の続きとして読む。
	pub fn read(&mut self, frame: &ImageFrame) -> anyhow::Result<FoundBody> {
		let image = rgb(frame)?;
		// なめらかにする計算は、時刻が進むことを前提にする。
		let us = i64::try_from(frame.metadata.capture_timestamp_ns / 1000)?.max(self.last_us + 1);
		self.last_us = us;
		Ok(FoundBody(self.body.run(image, us)))
	}
}

impl DetailStage {
	/// `body` は、同じ画像を前半で読んだ結果。画像は前半と同じ順で渡す。
	pub fn read(&mut self, frame: &ImageFrame, body: FoundBody) -> anyhow::Result<Box<NativeMediaPipeOutput>> {
		let image = rgb(frame)?;
		let found = self.0.run(image, body.0.as_ref());
		let (w, h) = (image.w, image.h);
		let (w, h) = (w as f32, h as f32);
		let on_image = |p: &holistic::P3| point([p[0] / w, p[1] / h, p[2] / w]);
		let mut out = Box::<NativeMediaPipeOutput>::default();
		if let Some(b) = &body.0 {
			let pose = &mut out.pose;
			for i in 0..POSE_LANDMARK_COUNT {
				let (visibility, presence) = (b.sure[i], b.seen[i]);
				pose.landmarks[i] = NativeLandmark {
					visibility,
					presence,
					..on_image(&b.p[i])
				};
				pose.world_landmarks[i] = NativeLandmark {
					visibility,
					presence,
					..point(b.world[i])
				};
				pose.confidence += visibility.max(presence) / POSE_LANDMARK_COUNT as f32;
			}
			pose.landmark_count = POSE_LANDMARK_COUNT as u32;
			pose.world_landmark_count = POSE_LANDMARK_COUNT as u32;
		}
		for (right, (p, world)) in found.hands.iter().enumerate().filter_map(|(i, h)| Some((i, h.as_ref()?))) {
			let hand = &mut out.hands.hands[out.hands.hand_count as usize];
			out.hands.hand_count += 1;
			*hand = NativeHand {
				landmarks: std::array::from_fn(|i| on_image(&p[i])),
				world_landmarks: std::array::from_fn(|i| point(world[i])),
				landmark_count: HAND_LANDMARK_COUNT as u32,
				world_landmark_count: HAND_LANDMARK_COUNT as u32,
				handedness_score: 1.0,
				handedness_is_right: right as u8,
				confidence: 1.0,
			};
		}
		if let Some((p, scores)) = &found.face {
			out.face = NativeFace {
				landmarks: std::array::from_fn(|i| on_image(&p[i])),
				landmark_count: FACE_LANDMARK_COUNT as u32,
				confidence: 1.0,
				blendshapes: std::array::from_fn(|i| NativeFaceBlendshape {
					name: BLENDSHAPE_NAMES[i],
					score: scores[i],
				}),
				blendshape_count: MAX_FACE_BLENDSHAPES as u32,
			};
		}
		Ok(out)
	}
}

fn point([x, y, z]: holistic::P3) -> NativeLandmark {
	NativeLandmark {
		x,
		y,
		z,
		visibility: 1.0,
		presence: 1.0,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	const ALL: Parts = Parts { face: true, hands: true };
	const ONE: Effort = Effort {
		together: false,
		..Effort::FULL
	};

	fn picture(at: u64) -> ImageFrame {
		let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/pose/pose-7.png");
		let p = image::open(path).unwrap().to_rgb8();
		ImageFrame::new_rgb8(at, at * 33_000_000, "test", p.width(), p.height(), p.into_raw()).unwrap()
	}

	fn numbers(o: &NativeMediaPipeOutput) -> Vec<f32> {
		let hands = o.hands.hands.iter().flat_map(|h| h.landmarks.iter().chain(&h.world_landmarks));
		let points = o
			.pose
			.landmarks
			.iter()
			.chain(&o.pose.world_landmarks)
			.chain(&o.face.landmarks)
			.chain(hands);
		points
			.flat_map(|p| [p.x, p.y, p.z, p.visibility, p.presence])
			.chain(o.face.blendshapes.iter().map(|b| b.score))
			.collect()
	}

	#[test]
	fn every_cpu_level_finds_the_same_person() {
		let mut first: Option<Vec<Vec<f32>>> = None;
		for level in Level::usable() {
			let mut engine = NativeMediaPipeImageEngine::with_level(ALL, ONE, level);
			let all: Vec<_> = (1..=3)
				.map(|i| {
					let o = engine.process_rgb_frame(&picture(i)).unwrap();
					assert_eq!((o.pose.landmark_count, o.hands.hand_count, o.face.landmark_count), (33, 2, 478));
					// 本人の右手は、画像では左に写る。
					assert_eq!(o.hands.hands.map(|h| h.handedness_is_right), [0, 1]);
					assert!(o.hands.hands[1].landmarks[0].x < 0.5 && o.hands.hands[0].landmarks[0].x > 0.5);
					numbers(&o)
				})
				.collect();
			let first = first.get_or_insert_with(|| all.clone());
			for (a, b) in first.iter().flatten().zip(all.iter().flatten()) {
				assert!((a - b).abs() < 2e-3, "{level:?}: {a} {b}");
			}
		}
	}

	#[test]
	fn computing_together_changes_nothing() {
		let [mut one, mut all] = [ONE, Effort::FULL].map(|effort| NativeMediaPipeImageEngine::new(ALL, effort));
		for i in 1..=2 {
			assert_eq!(
				one.process_rgb_frame(&picture(i)).unwrap(),
				all.process_rgb_frame(&picture(i)).unwrap()
			);
		}
	}

	#[test]
	fn overlapping_the_stages_changes_nothing() {
		let frames: Vec<_> = (1..=4).map(picture_at(picture(1))).collect();
		let mut whole = NativeMediaPipeImageEngine::new(ALL, Effort::FULL);
		let (mut first, mut second) = NativeMediaPipeImageEngine::new(ALL, Effort::FULL).into_stages();
		let (tx, rx) = std::sync::mpsc::sync_channel(0);
		std::thread::scope(|s| {
			let frames = &frames;
			s.spawn(move || frames.iter().for_each(|f| tx.send(first.read(f).unwrap()).unwrap()));
			for f in frames {
				assert_eq!(second.read(f, rx.recv().unwrap()).unwrap(), whole.process_rgb_frame(f).unwrap());
			}
		});
	}

	#[test]
	fn a_still_hand_is_reused_but_never_when_the_picture_changes() {
		let thrifty = Effort {
			reuse_still_hands: true,
			..Effort::FULL
		};
		let [mut full, mut thin] = [Effort::FULL, thrifty].map(|e| NativeMediaPipeImageEngine::new(ALL, e));
		let mut both = |f: &ImageFrame| [&mut full, &mut thin].map(|e| e.process_rgb_frame(f).unwrap());
		let points = |o: &NativeMediaPipeOutput| o.hands.hands.map(|h| h.landmarks);
		let still = picture_at(picture(1));

		let [a, b] = both(&still(1));
		assert_eq!(a, b);
		// 33ms ごとに6枚までは前の答え。体と顔は毎回読む。
		for i in 2..=7 {
			let [a, now] = both(&still(i));
			assert_eq!(points(&now), points(&b), "{i}");
			assert_eq!((&a.pose, &a.face), (&now.pose, &now.face));
		}
		// 200ms を過ぎたら読み直す。
		assert_ne!(points(&both(&still(8))[1]), points(&b));

		// 片手だけ塗りつぶすと、すぐに読み直し、毎回読む時と同じ答えになる。
		let mut gone = still(9);
		let (w, h) = (gone.width as usize, gone.height as usize);
		for y in 0..h * 3 / 5 {
			std::sync::Arc::make_mut(&mut gone.data)[(y * w + w * 3 / 5) * 3..(y + 1) * w * 3].fill(90);
		}
		let before = points(&both(&still(9))[1]);
		gone.metadata.capture_timestamp_ns += 10_000_000;
		let [a, now] = both(&gone);
		assert_eq!(a.hands.hand_count, now.hands.hand_count);
		assert_ne!(points(&now)[0], before[0]);
	}

	#[test]
	fn unneeded_parts_are_not_read() {
		let mut engine = NativeMediaPipeImageEngine::new(Parts { face: false, hands: false }, Effort::FULL);
		let o = engine.process_rgb_frame(&picture(1)).unwrap();
		assert_eq!((o.pose.landmark_count, o.hands.hand_count, o.face.landmark_count), (33, 0, 0));
	}

	#[test]
	fn an_empty_picture_and_odd_sizes_are_safe() {
		let mut engine = NativeMediaPipeImageEngine::new(ALL, Effort::FULL);
		engine.process_rgb_frame(&picture(9)).unwrap();
		for (w, h) in [(640, 480), (1, 1), (3, 700), (700, 3)] {
			let blank = ImageFrame::new_rgb8(1, 0, "test", w, h, vec![0u8; (w * h * 3) as usize]).unwrap();
			for _ in 0..2 {
				engine.process_rgb_frame(&blank).unwrap();
			}
			let o = engine.process_rgb_frame(&blank).unwrap();
			assert_eq!(*o, NativeMediaPipeOutput::default(), "{w}x{h}");
		}
	}

	#[test]
	fn a_padded_picture_reads_the_same() {
		let tight = picture(1);
		let mut padded = tight.clone();
		padded.stride_bytes += 13;
		padded.data = tight
			.data
			.chunks(tight.stride_bytes as usize)
			.flat_map(|row| row.iter().copied().chain([200; 13]))
			.collect();
		let [a, b] = [&tight, &padded].map(|p| NativeMediaPipeImageEngine::new(ALL, Effort::FULL).process_rgb_frame(p).unwrap());
		assert_eq!(a, b);
	}

	#[test]
	fn broken_frames_are_refused() {
		let good = ImageFrame::new_rgb8(1, 0, "test", 2, 2, vec![0u8; 12]).unwrap();
		let mut engine = NativeMediaPipeImageEngine::new(Parts { face: false, hands: false }, ONE);
		let mut refuse = |change: fn(&mut ImageFrame), text: &str| {
			let mut f = good.clone();
			change(&mut f);
			let error = engine.process_rgb_frame(&f).unwrap_err().to_string();
			assert!(error.contains(text), "{error}");
		};
		refuse(|f| f.pixel_format = PixelFormat::Rgba8, "Rgb8");
		refuse(|f| f.data = vec![0; 11].into(), "stride * height");
		refuse(|f| f.stride_bytes = 5, "width * 3");
		refuse(|f| f.width = 0, "non-zero");
	}

	/// 速さを測る。`cargo test --release -p un-motion-mediapipe-native speed -- --ignored --nocapture`
	#[test]
	#[ignore = "takes a while and needs a quiet PC"]
	fn speed() {
		let frames: Vec<_> = (1..=80).map(picture_at(picture(1))).collect();
		for level in Level::usable() {
			for together in [false, true] {
				let start = std::time::Instant::now();
				let mut engine = NativeMediaPipeImageEngine::with_level(ALL, Effort { together, ..ONE }, level);
				let open = start.elapsed().as_secs_f64() * 1e3;
				let mut ms: Vec<_> = frames
					.iter()
					.map(|f| {
						let t = std::time::Instant::now();
						engine.process_rgb_frame(f).unwrap();
						t.elapsed().as_secs_f64() * 1e3
					})
					.skip(10)
					.collect();
				ms.sort_by(f64::total_cmp);
				println!(
					"{level:?} together={together} open {open:.0} ms, median {:.1} ms, P95 {:.1} ms",
					ms[35], ms[66]
				);
			}
		}
	}

	fn picture_at(base: ImageFrame) -> impl Fn(u64) -> ImageFrame {
		move |i| {
			let mut f = base.clone();
			f.metadata.capture_timestamp_ns = i * 33_000_000;
			f
		}
	}
}
