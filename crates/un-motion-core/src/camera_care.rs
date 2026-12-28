//! カメラの写り方で困っている事を見分ける。
//!
//! 使うのは、明るさ・ざらつき・輪郭のくっきりさ・コマ数・手の場所の数値だけ。画像は残さない。

use std::collections::VecDeque;
use un_motion_interfaces::{CameraNotice, ImageFrame};
use un_motion_mediapipe_native::{HAND_LANDMARK_COUNT, NativeLandmark, NativeMediaPipeOutput};

const SECOND: u64 = 1_000_000_000;
/// 明るさとざらつきを測る間隔。
const LIGHT_EVERY_NS: u64 = SECOND / 5;
/// 覚えておく長さ。
const REMEMBER_NS: u64 = 60 * SECOND;
/// 明るさ (0〜255) がこれを下回ると暗い。戻る時は、行き来しないように少し上で。
const DARK: [f32; 2] = [45.0, 58.0];
/// 止まっている所の、1コマごとのばらつき。暗い所で感度を上げたカメラは大きい。
const GRAINY: [f32; 2] = [7.0, 5.0];
/// 頼んだ速さに対する、届いている速さ。
const SLOW: [f32; 2] = [0.75, 0.85];
/// 止まった手に対する、動く手のくっきりさ。
const BLURRED: [f32; 2] = [0.62, 0.72];
/// ぶれを比べるのに要る、止まった手と動く手の数。
const ENOUGH: usize = 12;
/// 手がこれより速い時を「動く手」とみなす。手の大きさ / 秒。
const FAST: f32 = 3.0;
const STILL: f32 = 0.3;
/// 画面の端とみなす幅。
const EDGE: f32 = 0.06;
/// 手が端で消えてから戻るまでが、この間なら「はみ出した」。長ければ、下ろして休んでいる。
const AWAY_NS: [u64; 2] = [SECOND / 4, 3 * SECOND];
const LEAVES: [f32; 2] = [3.0, 1.0];

type Rect = [f32; 4];

/// 新しい方から決まった数だけ、古すぎない値を持つ。
#[derive(Debug, Default)]
struct Recent(VecDeque<(u64, f32)>);

impl Recent {
	fn push(&mut self, now: u64, value: f32, most: usize) {
		self.forget(now);
		if self.0.len() >= most {
			self.0.pop_front();
		}
		self.0.push_back((now, value));
	}

	fn forget(&mut self, now: u64) {
		while self.0.front().is_some_and(|(at, _)| now.saturating_sub(*at) > REMEMBER_NS) {
			self.0.pop_front();
		}
	}

	fn middle(&self, least: usize) -> Option<f32> {
		(self.0.len() >= least).then(|| median(self.0.iter().map(|(_, v)| *v).collect()))
	}
}

#[derive(Debug, Default)]
struct Hand {
	/// 最後に見えた時刻と、点を囲む四角 (画像の割合)。
	seen: Option<(u64, Rect)>,
	/// 四角の動く速さ。画像の割合 / 秒。
	velocity: [f32; 2],
	/// 端で消えた時刻。
	left: Option<u64>,
}

impl Hand {
	/// 手の大きさで数えた速さ。
	fn pace(&self, aspect: f32) -> f32 {
		let Some((_, r)) = self.seen else { return 0.0 };
		let size = ((r[2] - r[0]) * aspect).max(r[3] - r[1]).max(0.02);
		(self.velocity[0] * aspect).hypot(self.velocity[1]) / size
	}
}

#[derive(Debug, Default)]
pub(crate) struct CameraCare {
	face: Option<(u64, Rect)>,
	hands: [Hand; 2],
	light: Recent,
	grain: Recent,
	still: Recent,
	fast: Recent,
	rate: Recent,
	leaves: Recent,
	points: Vec<u8>,
	light_at: u64,
	still_at: u64,
	notices: u32,
}

impl CameraCare {
	/// 認識に渡す前の画像。`rate` は、届いている速さと頼んだ速さ。
	pub(crate) fn picture(&mut self, image: &ImageFrame, rate: Option<(f32, f32)>) {
		let now = image.metadata.capture_timestamp_ns;
		let aspect = image.width as f32 / image.height.max(1) as f32;
		if now.saturating_sub(self.light_at) >= LIGHT_EVERY_NS {
			self.light_at = now;
			if let Some((seen, asked)) = rate.filter(|r| r.1 > 0.0) {
				self.rate.push(now, seen / asked, 25);
			}
			let face = self.face.filter(|(at, _)| now.saturating_sub(*at) < SECOND).map(|(_, r)| r);
			let points = pick(image, [0.0, 0.0, 1.0, 1.0], 48);
			if points.len() == self.points.len() && !points.is_empty() {
				let change = points
					.iter()
					.zip(&self.points)
					.map(|(a, b)| f32::from(a.abs_diff(*b)))
					.collect::<Vec<_>>();
				// 半分より多い所は動いていないので、まん中の値は、ばらつきだけを表す。
				self.grain.push(now, average_near_median(change) / 0.954, 25);
			}
			let lit = face.map(|r| pick(image, r, 16)).filter(|p| !p.is_empty());
			let lit: &[u8] = lit.as_deref().unwrap_or(&points);
			if !lit.is_empty() {
				let mean = lit.iter().map(|&v| f32::from(v)).sum::<f32>() / lit.len() as f32;
				self.light.push(now, mean, 25);
			}
			self.points = points;
			self.judge(now);
		}
		let grain = self.grain.middle(1).unwrap_or(0.0);
		for hand in &self.hands {
			let Some((at, rect)) = hand.seen.filter(|(at, _)| now.saturating_sub(*at) < SECOND / 10) else {
				continue;
			};
			let pace = hand.pace(aspect);
			let fast = pace > FAST;
			if !fast && (pace > STILL || now.saturating_sub(self.still_at) < LIGHT_EVERY_NS) {
				continue;
			}
			// 認識の結果は少し前の画像の物なので、今いるはずの所へずらす。
			let late = now.saturating_sub(at) as f32 * 1e-9;
			let [dx, dy] = hand.velocity.map(|v| v * late);
			let rect = [rect[0] + dx, rect[1] + dy, rect[2] + dx, rect[3] + dy];
			let Some(value) = sharpness(image, rect, grain) else { continue };
			if fast {
				self.fast.push(now, value, 40);
			} else {
				self.still_at = now;
				self.still.push(now, value, 40);
			}
		}
	}

	/// 認識の結果。
	pub(crate) fn found(&mut self, native: &NativeMediaPipeOutput, now: u64) {
		let count = (native.face.landmark_count as usize).min(native.face.landmarks.len());
		if let Some(rect) = around(&native.face.landmarks[..count]) {
			self.face = Some((now, rect));
		}
		for (side, hand) in self.hands.iter_mut().enumerate() {
			let found = native.hands.hands[..(native.hands.hand_count as usize).min(native.hands.hands.len())]
				.iter()
				.find(|h| h.landmark_count >= HAND_LANDMARK_COUNT as u32 && h.handedness_is_right == side as u8)
				.and_then(|h| around(&h.landmarks));
			let Some(rect) = found else {
				if let Some((at, rect)) = hand.seen
					&& now.saturating_sub(at) > SECOND / 10
				{
					let edge = rect[0].min(rect[1]).min(1.0 - rect[2]).min(1.0 - rect[3]) < EDGE;
					hand.left = edge.then_some(at);
					(hand.seen, hand.velocity) = (None, [0.0; 2]);
				}
				continue;
			};
			if let Some(left) = hand.left.take()
				&& (AWAY_NS[0]..=AWAY_NS[1]).contains(&now.saturating_sub(left))
			{
				self.leaves.push(now, 1.0, 20);
			}
			hand.velocity = match hand.seen {
				Some((at, before)) if now > at => {
					let dt = (now - at) as f32 * 1e-9;
					[0, 1].map(|i| (rect[i] + rect[i + 2] - before[i] - before[i + 2]) * 0.5 / dt)
				}
				_ => [0.0; 2],
			};
			hand.seen = Some((now, rect));
		}
	}

	pub(crate) fn notices(&self) -> u32 {
		self.notices
	}

	/// 測った数値。基準を決める時に見る。
	#[cfg(test)]
	pub(crate) fn describe(&self) -> String {
		format!(
			"light {:?} grain {:?} rate {:?} still {:?}×{} fast {:?}×{} leaves {} notices {}",
			self.light.middle(1),
			self.grain.middle(1),
			self.rate.middle(1),
			self.still.middle(1),
			self.still.0.len(),
			self.fast.middle(1),
			self.fast.0.len(),
			self.leaves.0.len(),
			self.notices
		)
	}

	fn judge(&mut self, now: u64) {
		for list in [&mut self.still, &mut self.fast, &mut self.leaves] {
			list.forget(now);
		}
		let sharp = self
			.still
			.middle(ENOUGH)
			.zip(self.fast.middle(ENOUGH))
			.map(|(still, fast)| fast / still.max(1e-6));
		// 5秒続いて初めて知らせる。
		let (light, grain, rate) = (self.light.middle(25), self.grain.middle(25), self.rate.middle(25));
		let was = |n: CameraNotice| self.notices & n.bit() != 0;
		let below = |v: Option<f32>, [on, off]: [f32; 2], n| v.is_some_and(|v| v < if was(n) { off } else { on });
		let above = |v: Option<f32>, [on, off]: [f32; 2], n| v.is_some_and(|v| v >= if was(n) { off } else { on });
		let mut notices = 0;
		for (notice, on) in [
			(
				CameraNotice::Dark,
				below(light, DARK, CameraNotice::Dark) || above(grain, GRAINY, CameraNotice::Dark),
			),
			(CameraNotice::Slow, below(rate, SLOW, CameraNotice::Slow)),
			(CameraNotice::Blurred, below(sharp, BLURRED, CameraNotice::Blurred)),
			(
				CameraNotice::HandsLeave,
				above(Some(self.leaves.0.len() as f32), LEAVES, CameraNotice::HandsLeave),
			),
		] {
			if on {
				notices |= notice.bit();
			}
		}
		if notices != self.notices {
			tracing::info!(target: "un_motion_core::camera_care", ?light, ?grain, ?rate, ?sharp, leaves = self.leaves.0.len(), notices, "camera notices changed");
		}
		self.notices = notices;
	}
}

fn median(mut values: Vec<f32>) -> f32 {
	values.sort_by(f32::total_cmp);
	values[values.len() / 2]
}

/// まん中あたりの平均。明るさは整数なので、まん中の値そのものだと粗い。
fn average_near_median(mut values: Vec<f32>) -> f32 {
	values.sort_by(f32::total_cmp);
	let near = &values[values.len() * 2 / 5..values.len() * 3 / 5 + 1];
	near.iter().sum::<f32>() / near.len() as f32
}

fn around(points: &[NativeLandmark]) -> Option<Rect> {
	let first = points.first()?;
	let rect = points.iter().fold([first.x, first.y, first.x, first.y], |r, p| {
		[r[0].min(p.x), r[1].min(p.y), r[2].max(p.x), r[3].max(p.y)]
	});
	rect.iter().all(|v| v.is_finite()).then_some(rect)
}

fn pixels(image: &ImageFrame, rect: Rect) -> Option<[usize; 4]> {
	let (w, h) = (image.width as usize, image.height as usize);
	let at = |v: f32, size: usize| (v.clamp(0.0, 1.0) * size as f32) as usize;
	let r = [at(rect[0], w), at(rect[1], h), at(rect[2], w), at(rect[3], h)];
	let fits = image.stride_bytes as usize >= w * 3 && image.data.len() >= image.stride_bytes as usize * h;
	(fits && r[0] < r[2] && r[1] < r[3]).then_some(r)
}

/// 四角の中から、縦横 `side` 個ずつの緑の値を拾う。緑は、明るさにいちばん近い。
fn pick(image: &ImageFrame, rect: Rect, side: usize) -> Vec<u8> {
	let Some([x0, y0, x1, y1]) = pixels(image, rect) else {
		return Vec::new();
	};
	let stride = image.stride_bytes as usize;
	(0..side * side)
		.map(|i| {
			let x = x0 + (x1 - x0) * (i % side) / side;
			let y = y0 + (y1 - y0) * (i / side) / side;
			image.data[y * stride + x * 3 + 1]
		})
		.collect()
}

/// 輪郭のくっきりさ。隣との差の大きさを、全体の明暗の差で割る。ざらつきの分は引く。
fn sharpness(image: &ImageFrame, rect: Rect, grain: f32) -> Option<f32> {
	let [x0, y0, x1, y1] = pixels(image, rect)?;
	let (w, h) = ((x1 - x0) / 2, (y1 - y0) / 2);
	if w < 12 || h < 12 {
		return None;
	}
	let stride = image.stride_bytes as usize;
	let green = |x: usize, y: usize| f32::from(image.data[y * stride + x * 3 + 1]);
	let (mut sum, mut squares, mut edges) = (0.0_f32, 0.0_f32, 0.0_f32);
	let mut above = vec![0.0_f32; w];
	for row in 0..h {
		let mut left = 0.0;
		for (column, above) in above.iter_mut().enumerate() {
			let (x, y) = (x0 + column * 2, y0 + row * 2);
			let v = (green(x, y) + green(x + 1, y) + green(x, y + 1) + green(x + 1, y + 1)) * 0.25;
			sum += v;
			squares += v * v;
			if column > 0 {
				edges += (v - left) * (v - left);
			}
			if row > 0 {
				edges += (v - *above) * (v - *above);
			}
			(left, *above) = (v, v);
		}
	}
	let count = (w * h) as f32;
	let spread = squares / count - (sum / count).powi(2) - grain * grain / 4.0;
	// 明暗の差がほとんど無い所では比べられない。
	(spread > 25.0).then(|| (edges / count - grain * grain).max(0.0) / spread)
}

#[cfg(test)]
mod tests {
	use super::*;
	use un_motion_mediapipe_native::NativeHand;

	const W: usize = 320;
	const H: usize = 240;

	/// しま模様の手を `at` に置いた絵。`blur` は横のぶれ、`grain` はざらつき、`light` は明るさ。
	fn picture(n: u64, at: f32, blur: usize, grain: f32, light: f32) -> ImageFrame {
		let mut seed = n.wrapping_mul(7919) as u32 | 1;
		let mut data = vec![0u8; W * H * 3];
		for (i, pixel) in data.chunks_exact_mut(3).enumerate() {
			let (x, y) = (i % W, i / W);
			let hand = |x: f32| {
				if ((x - at * W as f32) / 14.0).rem_euclid(2.0) < 1.0 {
					1.2
				} else {
					0.6
				}
			};
			let v = (0..=blur).map(|b| hand(x as f32 + b as f32)).sum::<f32>() / (blur + 1) as f32;
			let near = (x as f32 / W as f32 - at - 0.1).abs() < 0.14;
			let v = if near && y > 80 && y < 190 { v } else { 1.0 };
			seed ^= seed << 13;
			seed ^= seed >> 17;
			seed ^= seed << 5;
			let noise = (seed as f32 / u32::MAX as f32 - 0.5) * grain * 3.46;
			pixel.fill((v * light + noise).clamp(0.0, 255.0) as u8);
		}
		ImageFrame::new_rgb8(n, n * SECOND / 60 + SECOND, "test", W as u32, H as u32, data).unwrap()
	}

	fn hand_at(x: Option<f32>) -> NativeMediaPipeOutput {
		let mut native = NativeMediaPipeOutput::default();
		if let Some(x) = x {
			native.hands.hand_count = 1;
			let mut hand = NativeHand {
				landmark_count: HAND_LANDMARK_COUNT as u32,
				handedness_is_right: 1,
				..NativeHand::default()
			};
			for (i, p) in hand.landmarks.iter_mut().enumerate() {
				p.x = x + 0.2 * (i % 5) as f32 / 4.0;
				p.y = 0.4 + 0.3 * (i / 5) as f32 / 4.0;
			}
			native.hands.hands[0] = hand;
		}
		native
	}

	fn run(frames: u64, each: impl Fn(u64) -> (ImageFrame, Option<f32>), rate: Option<(f32, f32)>) -> u32 {
		let mut care = CameraCare::default();
		for n in 0..frames {
			let (image, hand) = each(n);
			let at = image.metadata.capture_timestamp_ns;
			care.picture(&image, rate);
			care.found(&hand_at(hand), at);
		}
		care.notices()
	}

	#[test]
	fn a_well_lit_camera_says_nothing() {
		assert_eq!(run(400, |n| (picture(n, 0.3, 0, 2.0, 120.0), Some(0.3)), Some((59.0, 60.0))), 0);
	}

	#[test]
	fn a_dark_or_grainy_picture_is_noticed_after_a_while() {
		let dark = |frames| run(frames, |n| (picture(n, 0.3, 0, 1.0, 25.0), None), None);
		assert_eq!((dark(200), dark(400)), (0, CameraNotice::Dark.bit()));
		assert_eq!(
			run(400, |n| (picture(n, 0.3, 0, 12.0, 120.0), None), None),
			CameraNotice::Dark.bit()
		);
	}

	#[test]
	fn a_camera_slower_than_asked_is_noticed() {
		assert_eq!(
			run(400, |n| (picture(n, 0.3, 0, 1.0, 120.0), None), Some((30.0, 60.0))),
			CameraNotice::Slow.bit()
		);
	}

	#[test]
	fn only_hands_that_smear_while_moving_are_blurred() {
		// 1秒止まり、1秒左右に振る。
		let place = |n: u64| {
			if n / 60 % 2 == 0 {
				0.3
			} else {
				0.3 + 0.12 * ((n % 60) as f32 * 0.21).sin()
			}
		};
		let moving = |n: u64| n / 60 % 2 == 1;
		let smear = |blur| {
			run(
				900,
				|n| (picture(n, place(n), if moving(n) { blur } else { 0 }, 2.0, 120.0), Some(place(n))),
				None,
			)
		};
		assert_eq!((smear(0), smear(10)), (0, CameraNotice::Blurred.bit()));
	}

	#[test]
	fn hands_cut_off_at_the_edge_are_not_mixed_up_with_resting_hands() {
		// 端で1秒消えて戻る事を繰り返す。
		let swing = |away: u64, x: f32| {
			run(
				60 * 40,
				move |n| (picture(n, 0.3, 0, 1.0, 120.0), (n % (away + 120) >= away).then_some(x)),
				None,
			)
		};
		assert_eq!(swing(60, 0.77), CameraNotice::HandsLeave.bit());
		assert_eq!(swing(60, 0.4), 0);
		assert_eq!(swing(300, 0.77), 0);
	}
}
