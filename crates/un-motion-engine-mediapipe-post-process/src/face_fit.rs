//! 表情と視線を、その人の動く幅に合わせる。
//!
//! 力を抜いた時の値を 0、いっぱいに動かした時の値を 1 にする。合わせるのは、測った物だけ。

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use un_motion_mediapipe_native::{NativeFace, NativeFaceBlendshape};

/// 合わせる値。視線は、向かい合う2つの値の差で1つに数える。
const CHANNELS: [(&str, &str, Option<&str>); COUNT] = [
	("smileLeft", "mouthSmileLeft", None),
	("smileRight", "mouthSmileRight", None),
	("mouthOpen", "jawOpen", None),
	("blinkLeft", "eyeBlinkLeft", None),
	("blinkRight", "eyeBlinkRight", None),
	("gazeLeftYaw", "eyeLookOutLeft", Some("eyeLookInLeft")),
	("gazeRightYaw", "eyeLookInRight", Some("eyeLookOutRight")),
	("gazeLeftPitch", "eyeLookUpLeft", Some("eyeLookDownLeft")),
	("gazeRightPitch", "eyeLookUpRight", Some("eyeLookDownRight")),
];
const COUNT: usize = 9;

/// 測る時にしてもらうこと。
pub const FACE_STEPS: [&str; 8] = ["rest", "smile", "open", "left", "right", "up", "down", "closed"];

/// これより狭い幅は、読み取れていないとみなす。広げると、揺れまで大きくなる。
const MIN_EXPRESSION: f32 = 0.2;
const MIN_GAZE: f32 = 0.2;
/// 視線がこれだけ動いていれば、狭くても `MIN_GAZE` の幅として使う。
const SEEN_GAZE: f32 = 0.08;
/// 毎回いっぱいまで動かさなくても、1 に届くように。
const REACH: f32 = 0.9;
/// 1つの動きに要る枚数。
const MIN_SAMPLES: usize = 8;
/// 頼んだ顔をしたと見分ける、力を抜いた時からの差。文を読む目の動きでは進まない広さにする。
const TRY_EXPRESSION: f32 = 0.25;
const TRY_GAZE: f32 = 0.2;
/// 上への動きは、もとの値が小さい。その代わり、文を読んでいる高さからの差で見る。
const TRY_UP: f32 = 0.1;
/// 読んでいる高さが上寄りでも、求める動きをこれより増やさない。
const READING: f32 = 0.08;
/// その顔を続けてもらう長さ。
const HOLD: Duration = Duration::from_millis(1_000);
/// 動き始めの、まだ途中の値は使わない。
const SETTLE: Duration = Duration::from_millis(200);
/// これより短い途切れ(まばたきなど)は、続いているとみなす。
const BLIP: Duration = Duration::from_millis(180);
/// 顔が見えない間がこれより長ければ、やり直す。
const LOST: Duration = Duration::from_millis(400);
const MIN_CONFIDENCE: f32 = 0.5;

/// `[いちばん小さい値, 力を抜いた値, いちばん大きい値]`。表情では、初めの2つが同じ。
pub type FaceRange = [f32; 3];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FaceFit([Option<FaceRange>; COUNT]);

fn usable(channel: usize, [low, rest, high]: FaceRange) -> bool {
	let gaze = CHANNELS[channel].2.is_some();
	let wide = if gaze { MIN_GAZE } else { MIN_EXPRESSION } - 1e-4;
	[low, rest, high].iter().all(|v| v.is_finite()) && high - rest >= wide && (!gaze || rest - low >= wide)
}

fn stretch(value: f32, [low, rest, high]: FaceRange) -> f32 {
	if value >= rest {
		((value - rest) / (high - rest)).min(1.)
	} else if low < rest {
		((value - rest) / (rest - low)).max(-1.)
	} else {
		0.
	}
}

impl FaceFit {
	/// 知らない名前と、使えない幅は読み飛ばす。
	pub fn new<'a>(ranges: impl IntoIterator<Item = (&'a str, FaceRange)>) -> Self {
		let mut fit = Self::default();
		for (name, range) in ranges {
			if let Some(i) = CHANNELS.iter().position(|c| c.0 == name).filter(|i| usable(*i, range)) {
				fit.0[i] = Some(range);
			}
		}
		fit
	}

	pub(crate) fn apply(&self, shapes: &mut [NativeFaceBlendshape]) {
		for (range, (_, more, less)) in self.0.iter().zip(CHANNELS) {
			let Some(range) = range else { continue };
			let value = stretch(read(shapes, more, less), *range);
			for (name, value) in [(Some(more), value), (less, -value)] {
				if let Some(shape) = shapes.iter_mut().find(|s| Some(s.name) == name) {
					shape.score = value.max(0.);
				}
			}
		}
	}
}

fn read(shapes: &[NativeFaceBlendshape], more: &str, less: Option<&str>) -> f32 {
	let score = |name| shapes.iter().find(|s| s.name == name).map_or(0., |s| s.score);
	score(more) - less.map_or(0., score)
}

/// 合わせる前の値。顔が見えていなければ `None`。
pub fn face_scores(face: &NativeFace) -> Option<Vec<f32>> {
	let shapes = &face.blendshapes[..(face.blendshape_count as usize).min(face.blendshapes.len())];
	(!shapes.is_empty() && face.confidence >= MIN_CONFIDENCE)
		.then(|| CHANNELS.iter().map(|(_, more, less)| read(shapes, more, *less)).collect())
}

/// 測った時刻と、その時の値。
pub type FaceSample = (Instant, Vec<f32>);

/// 1人の表情の幅を、頼んだ顔を1つずつ見つけながら測る。
#[derive(Debug, Default)]
pub struct FaceMeasure {
	steps: BTreeMap<String, Vec<Vec<f32>>>,
	recent: Vec<FaceSample>,
	/// いまの顔を探し始めてから、いちばん下を見ていた時の上下の視線。
	lowest: Option<f32>,
}

impl FaceMeasure {
	/// `step` の顔を探し始める。`rest` なら初めからやり直す。
	pub fn begin(&mut self, step: &str) {
		if step == FACE_STEPS[0] {
			self.steps.clear();
		}
		self.steps.remove(step);
		self.recent.clear();
		self.lowest = None;
	}

	/// 新しい値を足し、頼んだ顔がどれだけ続いたかを返す。1 になったら測り終えている。
	pub fn add(&mut self, step: &str, samples: Vec<FaceSample>) -> f32 {
		if self.steps.contains_key(step) {
			return 1.;
		}
		self.recent.extend(samples);
		let Some(last) = self.recent.last().map(|s| s.0) else {
			return 0.;
		};
		self.recent.retain(|s| last.duration_since(s.0) < HOLD * 3);
		let latest = self.recent.iter().rev().take_while(|s| last.duration_since(s.0) < SETTLE * 2);
		let latest: Vec<f32> = latest.map(|s| (s.1[7] + s.1[8]) / 2.).collect();
		// まばたきで一瞬下がった値は使わない。
		if latest.len() >= 2 && self.recent.iter().any(|s| (SETTLE..SETTLE * 2).contains(&last.duration_since(s.0))) {
			let pitch = quantile(latest.into_iter(), 0.5);
			self.lowest = Some(self.lowest.map_or(pitch, |low| low.min(pitch)));
		}
		let Some(since) = self.held_since(step) else {
			return 0.;
		};
		let held = last.duration_since(since);
		if held >= HOLD {
			let used = self.recent.iter().filter(|s| s.0 >= since + SETTLE);
			let used: Vec<_> = used.map(|s| s.1.clone()).collect();
			// 遅いカメラでは、枚数がそろうまで続けてもらう。
			if used.len() < MIN_SAMPLES {
				return 0.95;
			}
			self.recent.clear();
			self.steps.insert(step.to_owned(), used);
			return 1.;
		}
		held.as_secs_f32() / HOLD.as_secs_f32()
	}

	/// いま頼んだ顔をしているなら、いつから続いているか。
	fn held_since(&self, step: &str) -> Option<Instant> {
		let moved = |s: &[f32]| self.moved(step, s);
		let peak = self.recent.iter().map(|s| moved(&s.1)).fold(f32::MIN, f32::max);
		let enough = match step {
			"rest" => f32::MIN,
			"up" => TRY_UP.max(peak * 0.7),
			"left" | "right" | "down" => TRY_GAZE.max(peak * 0.7),
			_ => TRY_EXPRESSION.max(peak * 0.7),
		};
		let last = self.recent.last()?.0;
		let (mut since, mut seen) = (None, last);
		// 力を抜いた顔は、口元が落ち着いているかで見る。
		let mut calm = [[f32::MAX, f32::MIN]; 2];
		for (at, s) in self.recent.iter().rev() {
			if seen.duration_since(*at) > LOST {
				break;
			}
			seen = *at;
			if step == "rest" {
				for ([low, high], value) in calm.iter_mut().zip([(s[0] + s[1]) / 2., s[2]]) {
					(*low, *high) = (low.min(value), high.max(value));
				}
				if calm.iter().any(|[low, high]| high - low > 0.12) {
					break;
				}
			}
			if moved(s) >= enough {
				since = Some(*at);
			} else if since.unwrap_or(last).duration_since(*at) > BLIP {
				break;
			}
		}
		since
	}

	/// 頼んだ向きに、力を抜いた時からどれだけ動いたか。
	fn moved(&self, step: &str, s: &[f32]) -> f32 {
		let middle = |step: &str, of: [usize; 2]| {
			let samples = self.steps.get(step)?;
			Some(quantile(samples.iter().map(|s| (s[of[0]] + s[of[1]]) / 2.), 0.5))
		};
		let from_rest = |of: [usize; 2]| (s[of[0]] + s[of[1]]) / 2. - middle("rest", of).unwrap_or(f32::NAN);
		match step {
			"smile" => from_rest([0, 1]),
			"open" => from_rest([2, 2]),
			"closed" => from_rest([3, 4]),
			"left" => from_rest([5, 6]).abs(),
			// 左右を取り違えていても、もう一方の端が取れればよい。
			"right" => match (middle("left", [5, 6]), middle("rest", [5, 6])) {
				(Some(left), Some(rest)) => -from_rest([5, 6]) * (left - rest).signum(),
				_ => from_rest([5, 6]).abs(),
			},
			"up" => {
				let moved = from_rest([7, 8]);
				let reading = moved - ((s[7] + s[8]) / 2. - self.lowest.unwrap_or(f32::NAN));
				moved - reading.clamp(0., READING)
			}
			"down" => -from_rest([7, 8]),
			_ => 0.,
		}
	}

	/// 測り終えた物から、その人の幅を決める。
	pub fn finish(&mut self) -> anyhow::Result<BTreeMap<String, FaceRange>> {
		measure_face(&std::mem::take(self).steps)
	}
}

/// 小さい方から `at` の割合にある値。
fn quantile(values: impl Iterator<Item = f32>, at: f32) -> f32 {
	let mut all: Vec<f32> = values.collect();
	all.sort_by(f32::total_cmp);
	all[((all.len() - 1) as f32 * at).round() as usize]
}

/// 動きごとに集めた値から、その人の幅を決める。飛ばした物と、読み取れなかった物は含めない。
fn measure_face(steps: &BTreeMap<String, Vec<Vec<f32>>>) -> anyhow::Result<BTreeMap<String, FaceRange>> {
	let value = |step: &str, channel: usize, at: f32| Some(quantile(steps.get(step)?.iter().map(|s| s[channel]), at));
	let expression = |channel, step| {
		// 力を抜いていても揺れるので、その上の端を 0 とする。
		// 目は、途中のまばたきを数えないよう、真ん中に近い所を取る。
		let rest = value("rest", channel, if step == "closed" { 0.6 } else { 0.85 })?;
		Some([rest, rest, rest + (value(step, channel, 0.75)? - rest) * REACH])
	};
	let gaze = |channel, steps: [&str; 2]| {
		let rest = value("rest", channel, 0.5)?;
		// 左右を取り違えていてもよいように、動いた向きで分ける。
		let far = |sign: f32| {
			let moved = steps.iter().filter_map(|step| Some((value(step, channel, 0.5)? - rest) * sign));
			Some(moved.fold(0., f32::max)).filter(|moved| *moved >= SEEN_GAZE)
		};
		// 片側しか読めなければ、もう片側も同じ幅とみなす。正面のずれは直せる。
		let (less, more) = match (far(-1.), far(1.)) {
			(None, None) => return None,
			(less, more) => (less.or(more)?, more.or(less)?),
		};
		Some([rest - less.max(MIN_GAZE), rest, rest + more.max(MIN_GAZE)])
	};
	let mut found = BTreeMap::new();
	for (channel, (name, ..)) in CHANNELS.iter().enumerate() {
		let range = match channel {
			0 | 1 => expression(channel, "smile"),
			2 => expression(channel, "open"),
			3 | 4 => expression(channel, "closed"),
			5 | 6 => gaze(channel, ["left", "right"]),
			_ => gaze(channel, ["up", "down"]),
		};
		if let Some(range) = range.filter(|range| usable(channel, *range)) {
			found.insert((*name).to_owned(), range);
		}
	}
	// 片目や片側だけを広げると、左右がそろわなくなる。
	for pair in [[0, 1], [3, 4], [5, 6], [7, 8]].map(|p| p.map(|i| CHANNELS[i].0)) {
		if !pair.iter().all(|name| found.contains_key(*name)) {
			found.retain(|name, _| !pair.contains(&name.as_str()));
		}
	}
	anyhow::ensure!(!found.is_empty(), "no expression moved enough to be measured");
	Ok(found)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn shapes(values: &[(&'static str, f32)]) -> Vec<NativeFaceBlendshape> {
		values.iter().map(|&(name, score)| NativeFaceBlendshape { name, score }).collect()
	}

	/// 笑顔は 0.1〜0.5、口は 0.02〜0.42、まばたきは 0.15〜0.55、視線は上に 0.1 ずれた人。
	fn person(step: &str) -> Vec<f32> {
		let is = |s: &str| f32::from(step == s);
		let (yaw, pitch) = ((is("left") - is("right")) * 0.5, 0.1 + is("up") * 0.2 - is("down") * 0.4);
		let (smile, blink) = (0.1 + is("smile") * 0.4, 0.15 + is("closed") * 0.4);
		vec![smile, smile, 0.02 + is("open") * 0.4, blink, blink, yaw, yaw, pitch, pitch]
	}

	fn measured(person: impl Fn(&str) -> Vec<f32>) -> anyhow::Result<BTreeMap<String, FaceRange>> {
		measure_face(&FACE_STEPS.iter().map(|s| (s.to_string(), vec![person(s); 20])).collect())
	}

	fn fit(ranges: &BTreeMap<String, FaceRange>) -> FaceFit {
		FaceFit::new(ranges.iter().map(|(name, range)| (name.as_str(), *range)))
	}

	#[test]
	fn rest_becomes_zero_and_the_persons_own_limit_becomes_one() {
		let ranges = measured(person).unwrap();
		assert_eq!(ranges.len(), COUNT);
		let fit = fit(&ranges);
		let of = |smile, up, down| {
			let mut s = shapes(&[
				("mouthSmileLeft", smile),
				("eyeLookUpLeft", up),
				("eyeLookDownLeft", down),
				("browInnerUp", 0.3),
			]);
			fit.apply(&mut s);
			[s[0].score, s[1].score, s[2].score, s[3].score]
		};
		let near = |a: [f32; 4], b: [f32; 4]| assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3), "{a:?} {b:?}");
		near(of(0.1, 0.1, 0.), [0., 0., 0., 0.3]);
		near(of(0.5, 0.3, 0.), [1., 1., 0., 0.3]);
		near(of(0.05, 0., 0.3), [0., 0., 1., 0.3]);
		// 途中も飛ばずにつながる。正面が上に 0.1 ずれていても、下への動きが遅れない。
		near(of(0.28, 0.05, 0.), [0.5, 0., 0.125, 0.3]);
	}

	#[test]
	fn what_could_not_be_read_is_left_as_it_was() {
		let ranges = measured(|step| {
			let mut v = person(step);
			(v[0], v[2]) = (0.1, 0.02);
			v
		})
		.unwrap();
		// 片側だけ読めた笑顔も使わない。
		assert!(["smileLeft", "smileRight", "mouthOpen"].iter().all(|n| !ranges.contains_key(*n)));
		let mut s = shapes(&[("mouthSmileRight", 0.3), ("jawOpen", 0.3)]);
		fit(&ranges).apply(&mut s);
		assert_eq!([s[0].score, s[1].score], [0.3, 0.3]);
		assert!(measured(|_| person("rest")).is_err());
		assert!(measure_face(&BTreeMap::new()).is_err());
	}

	/// `seconds` の間、毎秒 60 枚で `value` を渡す。最後の進みぐあいを返す。
	fn feed(m: &mut FaceMeasure, now: &mut Instant, step: &str, seconds: f32, value: impl Fn(usize) -> Vec<f32>) -> f32 {
		let mut held = 0.;
		for i in 0..(seconds * 60.) as usize {
			*now += Duration::from_micros(16_667);
			held = m.add(step, vec![(*now, value(i))]);
			if held >= 1. {
				break;
			}
		}
		held
	}

	#[test]
	fn a_step_waits_for_the_face_and_for_it_to_be_held() {
		let (mut m, mut now) = (FaceMeasure::default(), Instant::now());
		for step in FACE_STEPS {
			m.begin(step);
			if step != "rest" {
				// 読んでいる間は、いくら待っても進まない。目が少し動いても同じ。
				let reading = |i: usize| {
					let mut v = person("rest");
					(5..9).for_each(|c| v[c] += 0.12 * (i as f32 / 9.).sin());
					v
				};
				let held = feed(&mut m, &mut now, step, 8., reading);
				// 上だけは境目が低い。線が少し伸びても、進みはしない。
				assert!(if step == "up" { held < 0.5 } else { held == 0. }, "{step} {held}");
				// すぐやめた顔は使わない。
				assert!((0.3..0.7).contains(&feed(&mut m, &mut now, step, 0.5, |_| person(step))), "{step}");
				assert_eq!(feed(&mut m, &mut now, step, 1., |_| person("rest")), 0., "{step}");
			}
			// 続けている間の、まばたき1回では途切れない。
			let held = feed(&mut m, &mut now, step, 1.2, |i| {
				person(if (30..36).contains(&i) { "rest" } else { step })
			});
			assert_eq!(held, 1., "{step}");
		}
		assert_eq!(m.finish().unwrap(), measured(person).unwrap());
	}

	#[test]
	fn a_slow_camera_can_be_measured_too() {
		for rate in [5, 15] {
			let (mut m, mut now) = (FaceMeasure::default(), Instant::now());
			for step in FACE_STEPS {
				m.begin(step);
				let mut hold = |face: &str, seconds: u64| {
					(0..seconds * rate).any(|_| {
						now += Duration::from_micros(1_000_000 / rate);
						m.add(step, vec![(now, person(face))]) >= 1.
					})
				};
				assert!(step == "rest" || !hold("rest", 1));
				assert!(hold(step, 3), "{step} at {rate}");
			}
			assert_eq!(m.finish().unwrap(), measured(person).unwrap());
		}
	}

	#[test]
	fn blinking_while_relaxed_does_not_spoil_the_blink() {
		let (mut m, mut now) = (FaceMeasure::default(), Instant::now());
		m.begin("rest");
		feed(&mut m, &mut now, "rest", 2., |i| {
			person(if (24..42).contains(&i) { "closed" } else { "rest" })
		});
		m.begin("closed");
		assert_eq!(feed(&mut m, &mut now, "closed", 2., |_| person("closed")), 1.);
		let expected = measured(person).unwrap();
		assert_eq!(m.finish().unwrap()["blinkLeft"], expected["blinkLeft"]);
	}

	#[test]
	fn a_small_look_up_is_told_from_reading_the_text_above() {
		let look = |up: f32| {
			let mut v = person("rest");
			(v[7], v[8]) = (0.1 + up, 0.1 + up);
			v
		};
		let (mut m, mut now) = (FaceMeasure::default(), Instant::now());
		m.begin("rest");
		feed(&mut m, &mut now, "rest", 2., |_| look(0.));
		m.begin("up");
		// 上寄りの文を読み続けても、真ん中と行き来しても進まない。
		assert_eq!(feed(&mut m, &mut now, "up", 5., |_| look(0.09)), 0.);
		assert_eq!(
			feed(&mut m, &mut now, "up", 5., |i| look(if i / 40 % 2 == 0 { 0. } else { 0.09 })),
			0.
		);
		m.begin("up");
		feed(&mut m, &mut now, "up", 2., |_| look(0.08));
		assert_eq!(feed(&mut m, &mut now, "up", 1.5, |_| look(0.19)), 1.);
		// 下は飛ばした。狭い幅は、広げすぎない。
		m.begin("down");
		let ranges = m.finish().unwrap();
		let [low, rest, high] = ranges["gazeLeftPitch"];
		assert!(
			(rest - 0.1).abs() < 1e-3 && (high - 0.3).abs() < 1e-3 && (low + 0.1).abs() < 1e-3,
			"{ranges:?}"
		);
	}

	#[test]
	fn skipped_faces_are_left_out_and_a_lost_face_starts_over() {
		let (mut m, mut now) = (FaceMeasure::default(), Instant::now());
		m.begin("rest");
		feed(&mut m, &mut now, "rest", 0.8, |_| person("rest"));
		now += Duration::from_secs(1);
		assert!(feed(&mut m, &mut now, "rest", 0.5, |_| person("rest")) < 0.6);
		assert_eq!(feed(&mut m, &mut now, "rest", 1., |_| person("rest")), 1.);
		m.begin("left");
		m.begin("open");
		assert_eq!(feed(&mut m, &mut now, "open", 2., |_| person("open")), 1.);
		assert_eq!(m.finish().unwrap().into_keys().collect::<Vec<_>>(), ["mouthOpen"]);
	}

	#[test]
	fn broken_settings_are_ignored() {
		let fit = FaceFit::new([
			("smileLeft", [0.5, 0.5, 0.5]),
			("mouthOpen", [0., f32::NAN, 1.]),
			("gazeLeftYaw", [0., 0., 0.5]),
			("unknown", [0., 0., 1.]),
		]);
		assert_eq!(fit, FaceFit::default());
	}
}
