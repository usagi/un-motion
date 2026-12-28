//! 合図。ハート・手を振る・拍手・頭の上の丸・腕の×を見分ける。
//!
//! 演出のきっかけに使うので、見落とすより、まちがって出す方を避ける。長さは、ハートでは手の平、ほかは肩幅を 1 とする。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use un_motion_frame::MotionExtension;
use un_motion_interfaces::SIGN;
use un_motion_mediapipe_native::{HAND_LANDMARK_COUNT, NativeHand, NativeLandmark, NativeMediaPipeOutput, NativePose};

const MS: u64 = 1_000_000;
/// 形が一瞬くずれても、続いているとみなす長さ。
const FLICKER: u64 = 120 * MS;
/// 合図が終わってから、次を受け付けるまで。
const REST: u64 = 500 * MS;
/// これより長く間が空いたら、途中までの動きを忘れる。
const BREAK: u64 = 500 * MS;
/// 手を振る4回の折り返しが入る長さ。
const WAVE: u64 = 2400 * MS;
const SEEN: f32 = 0.5;

/// この本体が出した合図の数。入力を開き直しても戻さず、受け手が数え違えないようにする。
static COUNT: AtomicU32 = AtomicU32::new(0);

type Point = [f32; 2];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sign {
	Heart,
	Wave,
	Clap,
	Maru,
	Batsu,
}

impl Sign {
	fn name(self) -> &'static str {
		match self {
			Self::Heart => "heart",
			Self::Wave => "wave",
			Self::Clap => "clap",
			Self::Maru => "maru",
			Self::Batsu => "batsu",
		}
	}

	/// 合図とみなすまで、形を保つ長さ。動きの合図は、回数で決める。
	fn settle(self) -> u64 {
		match self {
			Self::Heart => 400 * MS,
			Self::Maru => 600 * MS,
			Self::Batsu => 500 * MS,
			Self::Wave | Self::Clap => 0,
		}
	}

	/// 見えなくなってから、終わったとみなすまで。
	fn linger(self) -> u64 {
		match self {
			Self::Wave | Self::Clap => 800 * MS,
			_ => 300 * MS,
		}
	}
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Signs {
	last: Option<Sign>,
	/// 出している合図と、最後に見えた時刻。
	held: Option<(Sign, u64)>,
	/// 保たれるのを待っている形と、始まりと、最後に見えた時刻。
	forming: Option<(Sign, u64, u64)>,
	rest_until: u64,
	seen_ns: u64,
	sway: [Swing; 2],
	rock: Swing,
	claps: Swing,
}

impl Signs {
	pub(crate) fn update(&mut self, native: &NativeMediaPipeOutput, aspect: f32, now: u64) {
		if now.saturating_sub(self.seen_ns) > BREAK || now < self.seen_ns {
			*self = Self {
				last: self.last,
				..Self::default()
			};
		}
		self.seen_ns = now;
		let arms = Arms::new(native, aspect);
		let held = self.held.map(|held| held.0);
		let shape = heart(native, aspect).or_else(|| arms.as_ref().and_then(|arms| arms.shape(held)));
		let moving = self.moving(native, arms.as_ref(), aspect, now);
		let sign = shape.or(moving);

		if let Some((held, last)) = &mut self.held {
			if sign == Some(*held) {
				*last = now;
			} else if now - *last > held.linger() {
				self.held = None;
				self.rest_until = now + REST;
			}
			return;
		}
		if now < self.rest_until {
			// 受け付けない間の動きは、明けてからも数えない。
			self.forming = None;
			self.sway = Default::default();
			self.claps = Swing::default();
			return;
		}
		if let Some(sign) = sign {
			let since = match self.forming {
				Some((before, since, _)) if before == sign => since,
				_ => now,
			};
			self.forming = Some((sign, since, now));
			if now - since >= sign.settle() {
				COUNT.fetch_add(1, Ordering::Relaxed);
				self.forming = None;
				self.last = Some(sign);
				self.held = Some((sign, now));
			}
		} else if self.forming.is_some_and(|(_, _, last)| now - last > FLICKER) {
			self.forming = None;
		}
	}

	/// 毎回添える。まだ1度も無い時も送り、受け手が最初の1回を見分けられるようにする。
	pub(crate) fn extension(&self) -> MotionExtension {
		MotionExtension {
			namespace: SIGN.0.into(),
			name: SIGN.1.into(),
			value: format!(
				r#"{{"name":"{}","count":{},"held":{}}}"#,
				self.last.map_or("", Sign::name),
				COUNT.load(Ordering::Relaxed),
				self.held.is_some()
			),
		}
	}

	fn moving(&mut self, native: &NativeMediaPipeOutput, arms: Option<&Arms>, aspect: f32, now: u64) -> Option<Sign> {
		let gap = arms.and_then(Arms::gap);
		self.claps.follow(gap, 0.2, 300 * MS, now);
		// 近づいた時だけを数える。離れたままの往復は、拍手ではない。
		if self.claps.turns(now, 1500 * MS, |turn| !turn.high && turn.at < 0.6) >= 3 {
			return Some(Sign::Clap);
		}
		// 体ごと揺れているだけの時に出さないよう、両肩の中央から測る。手と体では読み取りの遅れが違い、
		// 揺れが少し残るので、体よりずっと大きく振れた時だけを数える。
		let body = seen(&native.pose, 11, aspect).zip(seen(&native.pose, 12, aspect));
		let body = body.map(|(a, b)| ((a[0] + b[0]) * 0.5, distance(a, b).max(0.05)));
		self.rock.follow(body.map(|(middle, unit)| middle / unit), 0.05, FLICKER, now);
		let rock = self.rock.turns.iter().filter(|turn| now - turn.when <= WAVE);
		let rock = rock.map(|turn| turn.size).fold(0.0, f32::max);
		let mut waving = false;
		for (side, sway) in self.sway.iter_mut().enumerate() {
			// もう片方の手が胸の前にある時は、拍手や作業の途中とみなす。
			let busy = arms.is_some_and(|arms| arms.before_chest(1 - side));
			let hand = hands(native).find(|hand| hand.handedness_is_right == side as u8);
			let at = body
				.zip(hand)
				.filter(|(_, hand)| !busy && raised_palm(hand, aspect))
				.map(|((middle, unit), hand)| (flat(&hand.landmarks[12], aspect)[0] - middle) / unit);
			sway.follow(at, 0.2, FLICKER, now);
			waving |= sway.turns(now, WAVE, |turn| turn.size > 2.0 * rock) >= 4;
		}
		waving.then_some(Sign::Wave)
	}
}

/// 行って戻る動き。
#[derive(Clone, Debug, Default)]
struct Swing {
	/// 今の向きと、その向きで一番遠い所と、動き始めた所。
	going: Option<(bool, f32, f32)>,
	turns: VecDeque<Turn>,
	seen: u64,
}

#[derive(Clone, Copy, Debug)]
struct Turn {
	high: bool,
	at: f32,
	/// 前の折り返しからの長さ。
	size: f32,
	when: u64,
}

impl Swing {
	fn follow(&mut self, value: Option<f32>, least: f32, wait: u64, now: u64) {
		let Some(value) = value else {
			if now.saturating_sub(self.seen) > wait {
				self.going = None;
				self.turns.clear();
			}
			return;
		};
		self.seen = now;
		let (up, far, from) = self.going.get_or_insert((true, value, value));
		let back = if *up { *far - value } else { value - *far };
		if back > least {
			self.turns.push_back(Turn {
				high: *up,
				at: *far,
				size: (*far - *from).abs(),
				when: now,
			});
			(*up, *far, *from) = (!*up, value, *far);
			if self.turns.len() > 12 {
				self.turns.pop_front();
			}
		} else if back < 0.0 {
			*far = value;
		}
	}

	fn turns(&self, now: u64, within: u64, count: impl Fn(&Turn) -> bool) -> usize {
		self.turns.iter().filter(|turn| now - turn.when <= within && count(turn)).count()
	}
}

struct Arms {
	/// 肩幅。横を向いて縮む分は、耳の間で補う。
	unit: f32,
	nose: Point,
	/// 本人の左、右の順。
	shoulders: [Point; 2],
	elbows: [Point; 2],
	wrists: [Point; 2],
	/// 人さし指の先。体の読み取りは指先まで正しくないので、手の読み取りから取る。
	tips: [Option<Point>; 2],
}

impl Arms {
	fn new(native: &NativeMediaPipeOutput, aspect: f32) -> Option<Self> {
		let pose = &native.pose;
		let seen = |index| seen(pose, index, aspect);
		let shoulders = [seen(11)?, seen(12)?];
		let ears = distance(flat(&pose.landmarks[7], aspect), flat(&pose.landmarks[8], aspect));
		let unit = distance(shoulders[0], shoulders[1]).max(ears * 1.8);
		(unit > 0.05).then_some(Self {
			unit,
			nose: seen(0)?,
			shoulders,
			elbows: [seen(13)?, seen(14)?],
			wrists: [seen(15)?, seen(16)?],
			tips: [0, 1].map(|side| {
				let hand = hands(native).find(|hand| hand.handedness_is_right == side)?;
				Some(flat(&hand.landmarks[8], aspect))
			}),
		})
	}

	fn shape(&self, held: Option<Sign>) -> Option<Sign> {
		let Self {
			unit,
			nose,
			shoulders,
			elbows,
			wrists,
			..
		} = self;
		let both = |test: &dyn Fn(usize) -> bool| test(0) && test(1);
		let wrist_gap = distance(wrists[0], wrists[1]) / unit;
		let elbow_gap = distance(elbows[0], elbows[1]) / unit;
		// 頭の上で両手の先を合わせ、ひじを横へ張る。姿勢合わせの U では、手の先が離れている。
		if both(&|i| nose[1] - wrists[i][1] > 0.3 * unit && shoulders[i][1] - elbows[i][1] > 0.15 * unit)
			&& elbow_gap > 1.35
			&& (wrist_gap < 0.6 || wrist_gap < 1.4 && self.every_tip(&|tip| tip.abs() < 0.16))
		{
			return Some(Sign::Maru);
		}
		// 腕組みと違い、前腕が立っている。片方のひじが高いこともあるので、左右を合わせて見る。手首を重ねた形では前腕の線が交わらないので、手の先が反対側へ出ているかを見る。
		let raised = [0, 1].map(|i| (elbows[i][1] - wrists[i][1]) / unit);
		if raised.iter().all(|up| *up > -0.05)
			&& raised[0] + raised[1] > if held == Some(Sign::Batsu) { 0.15 } else { 0.3 }
			&& (crosses([elbows[0], wrists[0]], [elbows[1], wrists[1]]) || wrist_gap < 0.6 && self.every_tip(&|tip| tip < -0.2))
			&& angle_between([elbows[0], wrists[0]], [elbows[1], wrists[1]]) > 50f32.to_radians()
		{
			return Some(Sign::Batsu);
		}
		None
	}

	/// 見えている手の先が、どれも `test` に合うか。先の位置は、両手首の中央から自分の側へ離れる向きが +。
	fn every_tip(&self, test: &dyn Fn(f32) -> bool) -> bool {
		let middle = (self.wrists[0][0] + self.wrists[1][0]) * 0.5;
		let side = (self.shoulders[0][0] - self.shoulders[1][0]).signum();
		let mut tips = [(self.tips[0], side), (self.tips[1], -side)]
			.into_iter()
			.filter_map(|(tip, side)| Some((tip?[0] - middle) * side / self.unit))
			.peekable();
		tips.peek().is_some() && tips.all(test)
	}

	fn before_chest(&self, side: usize) -> bool {
		let [x, y] = self.wrists[side];
		let [a, b] = self.shoulders;
		let across = (x - (a[0] + b[0]) * 0.5).abs() / self.unit;
		let down = (y - (a[1] + b[1]) * 0.5) / self.unit;
		across < 0.42 && down < 1.0
	}

	/// 胸の前に出した両手首の間。高さがそろっていない時や、下ろしている時、腕を交差している時は `None`。
	fn gap(&self) -> Option<f32> {
		let level = (self.wrists[0][1] - self.wrists[1][1]).abs() < 0.45 * self.unit;
		let up = (0..2).all(|i| self.wrists[i][1] - self.elbows[i][1] < 0.15 * self.unit);
		(level && up && !self.every_tip(&|tip| tip < -0.2)).then(|| distance(self.wrists[0], self.wrists[1]) / self.unit)
	}
}

/// 画面の中に、はっきり見えている体の点。
fn seen(pose: &NativePose, index: usize, aspect: f32) -> Option<Point> {
	let p = pose.landmarks[index];
	(pose.landmark_count > 16 && p.visibility >= SEEN && (0.0..=1.0).contains(&p.x) && (0.0..=1.0).contains(&p.y)).then(|| flat(&p, aspect))
}

fn hands(native: &NativeMediaPipeOutput) -> impl Iterator<Item = &NativeHand> {
	native
		.hands
		.hands
		.iter()
		.take(native.hands.hand_count as usize)
		.filter(|hand| hand.landmark_count >= HAND_LANDMARK_COUNT as u32 && hand.confidence.max(hand.handedness_score) >= SEEN)
}

/// 人さし指どうしと親指どうしの先が付き、人さし指が上へふくらんでいる。
fn heart(native: &NativeMediaPipeOutput, aspect: f32) -> Option<Sign> {
	let mut pair = hands(native).map(|hand| hand.landmarks.map(|p| flat(&p, aspect)));
	let (a, b) = (pair.next()?, pair.next()?);
	let unit = (palm(&a) + palm(&b)) * 0.5;
	let near = |i: usize| distance(a[i], b[i]) < 0.5 * unit;
	let tip = |i: usize| (a[i][1] + b[i][1]) * 0.5;
	// 真っすぐな指 (三角や合掌) では、先が一番高くなる。
	let round = [&a, &b].iter().all(|hand| hand[8][1] - hand[6][1].min(hand[7][1]) > 0.08 * unit);
	let apart = distance(a[0], b[0]) > 0.9 * unit && distance(a[6], b[6]) > 0.7 * unit;
	// 手首は親指の先の左右に分かれる。
	let middle = (a[4][0] + b[4][0]) * 0.5;
	let sides = (a[0][0] - middle) * (b[0][0] - middle) < 0.0;
	(unit > 0.02 && near(8) && near(4) && (0.4..2.5).contains(&((tip(4) - tip(8)) / unit)) && round && apart && sides)
		.then_some(Sign::Heart)
}

/// 手のひらをカメラへ向けて開き、上げている。
fn raised_palm(hand: &NativeHand, aspect: f32) -> bool {
	let at = hand.landmarks.map(|p| flat(&p, aspect));
	let unit = palm(&at);
	let straight = [8, 12, 16]
		.iter()
		.all(|&tip| distance(at[tip], at[0]) > 1.15 * distance(at[tip - 2], at[0]));
	let up = at[0][1] - at[12][1] > unit;
	let facing = distance(at[5], at[17]) > 0.45 * unit;
	unit > 0.02 && straight && up && facing
}

fn palm(hand: &[Point; HAND_LANDMARK_COUNT]) -> f32 {
	distance(hand[0], hand[9])
}

fn flat(p: &NativeLandmark, aspect: f32) -> Point {
	[p.x * aspect, p.y]
}

fn distance(a: Point, b: Point) -> f32 {
	(a[0] - b[0]).hypot(a[1] - b[1])
}

fn crosses(a: [Point; 2], b: [Point; 2]) -> bool {
	let side =
		|line: [Point; 2], p: Point| (line[1][0] - line[0][0]) * (p[1] - line[0][1]) - (line[1][1] - line[0][1]) * (p[0] - line[0][0]);
	side(a, b[0]) * side(a, b[1]) < 0.0 && side(b, a[0]) * side(b, a[1]) < 0.0
}

fn angle_between(a: [Point; 2], b: [Point; 2]) -> f32 {
	let along = |line: [Point; 2]| [line[1][0] - line[0][0], line[1][1] - line[0][1]];
	let (a, b) = (along(a), along(b));
	(a[0] * b[1] - a[1] * b[0]).abs().atan2(a[0] * b[0] + a[1] * b[1])
}

#[cfg(test)]
#[path = "sign_test.rs"]
mod tests;
