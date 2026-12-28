//! 「星座」の中身。動いている物ごとの状態を見分け、届いた姿を1人にまとめる。

use crate::i18n::Msg;
use crate::source::Engine;
use crate::state::{AppState, CapturerView};
use serde::Deserialize;
use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

/// 見えなくなった手を、薄く残しておく時間。
const LINGER: Duration = Duration::from_millis(1600);
/// 始めてから動きが届くまで、待ってよい時間。
/// これだけ待っても顔が見つからなければ、飛ばせることを伝える。
const FACE_HELP: Duration = Duration::from_secs(12);
const GRACE: Duration = Duration::from_secs(8);

pub type Point = [f32; 2];

/// 本体の `GET /api/runtime/figure` が返す姿。カメラの画像も、顔の点群も含まない。
/// 両肩の中央が原点、肩幅が 1、x は鏡で見た向き、y は下が +。
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Figure {
	pub sequence: u64,
	pub head: Option<Head>,
	pub face: Option<Face>,
	/// 本人の左、右の順。肩・ひじ・手首。
	pub arms: [Option<[Point; 3]>; 2],
	/// 本人の左、右の順。21 か所の節。
	pub hands: [Option<Vec<Point>>; 2],
	/// ほかの動きに足している、声の口の開き。
	pub voice: Option<f32>,
	/// 今出している合図の名前。
	pub sign: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub struct Head {
	pub center: Point,
	pub width: f32,
	pub roll: f32,
	pub yaw: f32,
	pub pitch: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub struct Face {
	pub eyes: [f32; 2],
	pub brow: f32,
	pub smile: f32,
	pub mouth: f32,
}

/// 動きの元が受け持つ所。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Uses {
	pub head: bool,
	/// 表情。頭の向きとは別の元から受け取れる。
	pub face: bool,
	pub arms: bool,
	pub hands: bool,
	/// 口を、マイクの声で動かす。
	pub mouth: bool,
}

impl Uses {
	pub fn voice_only(self) -> bool {
		self.mouth && !(self.head || self.face || self.arms || self.hands)
	}

	fn overlaps(self, other: Self) -> bool {
		self.head && other.head
			|| self.face && other.face
			|| self.arms && other.arms
			|| self.hands && other.hands
			|| self.mouth && other.mouth
	}

	fn join(self, other: Self) -> Self {
		Self {
			head: self.head || other.head,
			face: self.face || other.face,
			arms: self.arms || other.arms,
			hands: self.hands || other.hands,
			mouth: self.mouth || other.mouth,
		}
	}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Health {
	/// まだ何も届いていない。
	#[default]
	Silent,
	Live,
	/// 届いていたのに、途切れた。
	Stale,
	/// 本体が固まり、様子が分からない。
	Stuck,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Condition {
	Good,
	Preparing,
	/// 動きの行き先がない。
	NoTarget,
	/// 映っているが、人が見えない。
	Nobody,
	NoSignal,
}

#[derive(Clone, Debug, Default)]
struct Trace {
	figure: Figure,
	/// 手が最後に見えた形と時刻。
	hands: [Option<(Vec<Point>, Instant)>; 2],
	fresh: [bool; 2],
	/// 最後に出した合図と時刻。
	sign: Option<(Msg, Instant)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Calibration {
	/// この時刻に測り始める。
	Ready(u32, Instant),
	Measuring(u32),
	/// 表情と目を測る前に、画面とカメラの前へ落ち着くのを待っている。
	FaceReady(u32),
	/// この時刻に、表情と目を測り始める。
	FaceSoon(u32, Instant),
	/// 表情と目。何番目の顔を待っているか。`FACE_STEPS` の終わりまで来たら、まとめている。
	Face(u32, usize),
	/// この時刻に、動きを録り始める。
	RecordSoon(u32, Instant),
	Record(u32),
}

impl Calibration {
	/// 視線を測るので、窓が画面の真ん中にあってほしい。
	pub fn wants_center(self) -> bool {
		matches!(self, Self::FaceReady(_) | Self::FaceSoon(..) | Self::Face(..))
	}

	pub fn id(self) -> u32 {
		match self {
			Self::Ready(id, _) | Self::Measuring(id) | Self::FaceReady(id) | Self::FaceSoon(id, _) | Self::Face(id, _) => id,
			Self::RecordSoon(id, _) | Self::Record(id) => id,
		}
	}

	/// 手本の形を取ってもらう方か。
	pub fn posture(self) -> bool {
		matches!(self, Self::Ready(..) | Self::Measuring(_))
	}

	/// 始まるまでの秒読み。
	pub fn countdown(self) -> Option<Instant> {
		match self {
			Self::Ready(_, at) | Self::FaceSoon(_, at) | Self::RecordSoon(_, at) => Some(at),
			_ => None,
		}
	}
}

/// 表情と目を合わせる時の動き。本体に渡す名前と、頼む文。
pub const FACE_STEPS: [(&str, Msg); 8] = [
	("rest", Msg::FaceRest),
	("smile", Msg::FaceSmile),
	("open", Msg::FaceOpen),
	("left", Msg::FaceLeft),
	("right", Msg::FaceRight),
	("up", Msg::FaceUp),
	("down", Msg::FaceDown),
	("closed", Msg::FaceClosed),
];

/// いま待っている顔の、進みぐあい。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceWait {
	pub since: Instant,
	/// 次に本体へ聞く時刻。返事を待つ間は `None`。
	pub ask: Option<Instant>,
	/// その顔がどれだけ続いているか。
	pub held: f32,
}

#[derive(Default)]
pub struct Sky {
	pub face: Option<FaceWait>,
	/// 測るために、窓を画面の真ん中へ移してある。
	pub centered: bool,
	traces: HashMap<u32, Trace>,
	pub selected: Option<u32>,
	pub calibration: Option<Calibration>,
}

/// 描く手。`fresh` でなければ、見失ったばかりの名残。
pub struct DrawnHand<'a> {
	pub points: &'a [Point; 21],
	pub fresh: bool,
}

/// 1人分の姿。部分ごとに、どの元から来たかを添える。数字は `capturers` の並び順。
#[derive(Default)]
pub struct Person<'a> {
	pub members: Vec<usize>,
	pub head: Option<(Head, usize)>,
	pub face: Option<(Face, usize)>,
	pub mouth: Option<(f32, usize)>,
	pub arms: [Option<([Point; 3], usize)>; 2],
	pub hands: [Option<(DrawnHand<'a>, usize)>; 2],
	pub asleep: bool,
}

impl Sky {
	pub fn receive(&mut self, figures: Vec<(u32, Option<Figure>)>, now: Instant) {
		for (id, figure) in figures {
			let Some(mut figure) = figure else { continue };
			let trace = self.traces.entry(id).or_default();
			// 手の点列は前フレームから引き継げるよう、Trace だけが所有する。
			for (side, hand) in figure.hands.iter_mut().enumerate() {
				let points = hand.take().filter(|points| points.len() == 21);
				trace.fresh[side] = points.is_some();
				if let Some(points) = points {
					trace.hands[side] = Some((points, now));
				}
			}
			if let Some(sign) = figure.sign.as_deref().and_then(sign_name) {
				trace.sign = Some((sign, now));
			}
			trace.figure = figure;
		}
	}

	pub fn keep_only(&mut self, running: &[CapturerView]) {
		let ids: BTreeSet<u32> = running.iter().map(|c| c.id).collect();
		self.traces.retain(|id, _| ids.contains(id));
		self.selected = self.selected.filter(|id| ids.contains(id)).or(running.first().map(|c| c.id));
		self.calibration = self.calibration.filter(|c| ids.contains(&c.id()));
	}
}

/// 分と秒。
pub fn clock(seconds: u64) -> String {
	format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// 受け持ちが重ならない元どうしを、1人にまとめる。重なるなら別の人として並べる。
pub fn group(uses: &[Uses]) -> Vec<Vec<usize>> {
	let mut people: Vec<(Uses, Vec<usize>)> = Vec::new();
	for (i, &own) in uses.iter().enumerate() {
		match people.iter_mut().find(|(taken, _)| !taken.overlaps(own)) {
			Some((taken, members)) => {
				*taken = taken.join(own);
				members.push(i);
			}
			None => people.push((own, vec![i])),
		}
	}
	people.into_iter().map(|(_, members)| members).collect()
}

impl AppState {
	pub fn uses(&self, c: &CapturerView) -> Uses {
		self.profile_of(c).map(|p| p.uses()).unwrap_or_default()
	}

	pub fn condition(&self, c: &CapturerView) -> Condition {
		let sees = |parts: &[&str]| parts.iter().any(|p| c.seen.contains(*p));
		let uses = self.uses(c);
		match c.health {
			Health::Silent if c.age < GRACE => Condition::Preparing,
			Health::Silent | Health::Stale | Health::Stuck => Condition::NoSignal,
			Health::Live if uses.voice_only() => {
				if self.has_target(c) {
					Condition::Good
				} else {
					Condition::NoTarget
				}
			}
			Health::Live if !sees(&["Head", "Face", "Eyes", "LeftHand", "RightHand", "LeftArm", "RightArm"]) => Condition::Nobody,
			Health::Live if !self.has_target(c) => Condition::NoTarget,
			Health::Live => Condition::Good,
		}
	}

	/// 足した声が、マイクから届いているか。
	pub fn hears(&self, c: &CapturerView) -> bool {
		self.sky.traces.get(&c.id).is_some_and(|t| t.figure.voice.is_some())
	}

	fn has_target(&self, c: &CapturerView) -> bool {
		self.profile_of(c).is_none_or(|p| p.targets().contains(&true))
	}

	pub fn sky_selected(&self) -> Option<(usize, &CapturerView)> {
		self.capturers
			.iter()
			.enumerate()
			.find(|(_, c)| Some(c.id) == self.sky.selected)
			.or(self.capturers.first().map(|c| (0, c)))
	}

	/// 動いている元を、人ごとにまとめた姿。
	pub fn people(&self, now: Instant) -> Vec<Person<'_>> {
		let uses: Vec<Uses> = self.capturers.iter().map(|c| self.uses(c)).collect();
		group(&uses).into_iter().map(|members| self.person(members, &uses, now)).collect()
	}

	/// 1つの元だけで描く姿。
	pub fn alone(&self, index: usize, now: Instant) -> Person<'_> {
		let uses: Vec<Uses> = self.capturers.iter().map(|c| self.uses(c)).collect();
		self.person(vec![index], &uses, now)
	}

	fn person(&self, members: Vec<usize>, uses: &[Uses], now: Instant) -> Person<'_> {
		let mut person = Person {
			asleep: true,
			..Person::default()
		};
		let mut voice = None;
		for &i in &members {
			let c = &self.capturers[i];
			if !matches!(self.condition(c), Condition::Good | Condition::NoTarget) {
				continue;
			}
			person.asleep = false;
			let Some(trace) = self.sky.traces.get(&c.id) else { continue };
			let figure = &trace.figure;
			if uses[i].head {
				person.head = person.head.or(figure.head.map(|h| (h, i)));
			}
			if uses[i].face {
				person.face = person.face.or(figure.face.map(|f| (f, i)));
				person.mouth = person.mouth.or(figure.face.map(|f| (f.mouth, i)));
			}
			if uses[i].mouth {
				let open = figure.voice.or(figure.face.filter(|_| uses[i].voice_only()).map(|f| f.mouth));
				voice = voice.or(open.map(|open| (open, i)));
			}
			for side in 0..2 {
				if uses[i].arms && person.arms[side].is_none() {
					person.arms[side] = figure.arms[side].map(|a| (a, i));
				}
				if uses[i].hands && person.hands[side].is_none() {
					person.hands[side] =
						trace.hands[side]
							.as_ref()
							.filter(|(_, at)| now.duration_since(*at) < LINGER)
							.and_then(|(points, _)| <&[Point; 21]>::try_from(points.as_slice()).ok())
							.map(|points| (DrawnHand { points, fresh: trace.fresh[side] }, i));
				}
			}
		}
		// U.N. Avatar と同じ順。顔から口が取れている間は、声より優先する。
		person.mouth = person.mouth.or(voice);
		person.members = members;
		person
	}

	/// 見出しと、その下の一文。
	pub fn sky_heading(&self, now: Instant) -> (String, String) {
		let tr = |m| self.i18n.tr(m).to_string();
		if let Some(calibration) = self.sky.calibration {
			let id = calibration.id();
			let count = |m, at: Instant| {
				let left = at.saturating_duration_since(now).as_secs_f32().ceil().max(1.);
				self.i18n.format(m, &[("count", &format!("{left:.0}"))])
			};
			match calibration {
				Calibration::FaceReady(_) => {
					let sub = if self.sky.centered { Msg::FaceCentered } else { Msg::FaceReadySub };
					return (tr(Msg::FaceReady), tr(sub));
				}
				Calibration::RecordSoon(_, at) => return (tr(Msg::RecordSoon), count(Msg::PoseCount, at)),
				Calibration::Record(_) => {
					let passed = self.recording.as_ref().map_or(0, |r| now.duration_since(r.since).as_secs());
					return (tr(Msg::RecordNow), self.i18n.format(Msg::RecordTime, &[("time", &clock(passed))]));
				}
				Calibration::FaceSoon(_, at) => return (tr(FACE_STEPS[0].1), count(Msg::FaceCount, at)),
				Calibration::Face(_, step) => {
					let Some((_, title)) = FACE_STEPS.get(step) else {
						return (tr(Msg::FaceFinishing), String::new());
					};
					let wait = self.sky.face;
					let sub = if wait.is_some_and(|w| w.held > 0.) {
						Msg::FaceHold
					} else if step > 0 && wait.is_some_and(|w| now.duration_since(w.since) >= FACE_HELP) {
						Msg::FaceHelp
					} else if step > 0 {
						Msg::FaceAnytime
					} else {
						Msg::FaceStill
					};
					return (tr(*title), tr(sub));
				}
				_ => {}
			}
			let arms = self.capturers.iter().find(|c| c.id == id).is_some_and(|c| self.uses(c).arms);
			let title = tr(if arms { Msg::PoseArms } else { Msg::PoseFront });
			let sub = match calibration {
				Calibration::Ready(_, at) => count(Msg::PoseCount, at),
				_ => tr(Msg::PoseMeasuring),
			};
			return (title, sub);
		}
		if self.capturers.is_empty() {
			return (tr(Msg::SkyAsleep), tr(Msg::SkyPrivacy));
		}
		let worst = self.capturers.iter().max_by_key(|c| self.condition(c)).expect("not empty");
		let named = |m| self.i18n.format(m, &[("name", worst.name.as_str())]);
		let sign = self
			.capturers
			.iter()
			.filter_map(|c| self.sky.traces.get(&c.id)?.sign)
			.filter(|(_, at)| now.duration_since(*at) < LINGER)
			.max_by_key(|(_, at)| *at);
		if let Some((sign, _)) = sign
			&& self.condition(worst) == Condition::Good
		{
			return (self.i18n.format(Msg::SkySign, &[("name", &tr(sign))]), tr(Msg::SkySignSub));
		}
		match self.condition(worst) {
			Condition::Good if self.capturers.len() == 1 => {
				let rate = worst.sent_rate();
				let sub = if rate < 1. {
					tr(Msg::SkyGoodQuiet)
				} else {
					self.i18n.format(Msg::SkyGoodRate, &[("count", &format!("{rate:.0}"))])
				};
				(tr(Msg::SkyGood), sub)
			}
			Condition::Good => (
				self.i18n.format(Msg::SkyMany, &[("count", &self.capturers.len().to_string())]),
				tr(Msg::SkyManySub),
			),
			Condition::Preparing => (tr(Msg::SkyPreparing), tr(Msg::SkyPreparingSub)),
			Condition::NoTarget => (named(Msg::SkyNoTarget), tr(Msg::SkyNoTargetSub)),
			Condition::Nobody => (tr(Msg::SkyNobody), tr(Msg::SkyNobodySub)),
			Condition::NoSignal => (self.no_signal(worst), tr(self.no_signal_hint(worst))),
		}
	}

	pub fn no_signal(&self, c: &CapturerView) -> String {
		let msg = if c.health == Health::Stuck {
			Msg::SkyStuck
		} else {
			Msg::SkyNoSignal
		};
		self.i18n.format(msg, &[("name", c.name.as_str())])
	}

	fn no_signal_hint(&self, c: &CapturerView) -> Msg {
		if c.health == Health::Stuck {
			return Msg::HintStuck;
		}
		match self.profile_of(c).map(|p| p.engine()) {
			Some(Engine::Phone) => Msg::HintPhone,
			Some(Engine::App) => Msg::HintVmc,
			Some(Engine::Mic) => Msg::HintMic,
			Some(Engine::File) => Msg::HintFile,
			_ => Msg::HintCamera,
		}
	}
}

/// 知らない合図は出さない。
fn sign_name(name: &str) -> Option<Msg> {
	Some(match name {
		"heart" => Msg::SignHeart,
		"wave" => Msg::SignWave,
		"clap" => Msg::SignClap,
		"maru" => Msg::SignMaru,
		"batsu" => Msg::SignBatsu,
		_ => return None,
	})
}

impl CapturerView {
	/// いちばん速い送り先の、毎秒のコマ数。
	pub fn sent_rate(&self) -> f32 {
		self.zenoh_fps.max(if self.vmc_fps > 0. || self.osc_fps > 0. {
			self.inference_fps
		} else {
			0.
		})
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::state::Tab;
	use crate::theme::ThemePreference;

	const CAMERA: Uses = Uses {
		head: true,
		face: true,
		arms: true,
		hands: true,
		mouth: false,
	};

	#[test]
	fn sources_that_do_not_overlap_become_one_person() {
		let body = Uses { face: false, ..CAMERA };
		let phone = Uses {
			face: true,
			..Uses::default()
		};
		let mic = Uses {
			mouth: true,
			..Uses::default()
		};
		assert_eq!(group(&[body, phone, mic]), vec![vec![0, 1, 2]]);
		assert_eq!(group(&[CAMERA, phone, mic]), vec![vec![0, 2], vec![1]]);
		assert!(group(&[]).is_empty());
	}

	#[test]
	fn a_sign_is_named_for_a_moment_and_then_leaves() {
		let mut s = AppState::preview_sample(Tab::Home, ThemePreference::System, "ja-JP");
		s.capturers.truncate(1);
		let id = s.capturers[0].id;
		let now = Instant::now();
		let usual = s.sky_heading(now);
		let mut made = |name: &str| {
			let figure = Figure {
				sign: Some(name.into()),
				..Figure::default()
			};
			s.sky.receive(vec![(id, Some(figure))], now);
			(s.sky_heading(now), s.sky_heading(now + LINGER))
		};
		assert_eq!(made("someday"), (usual.clone(), usual.clone()), "知らない合図");
		let (shown, later) = made("heart");
		assert_eq!(shown.0, "合図：ハート");
		assert_eq!(later, usual);
	}

	#[test]
	fn a_voice_moves_the_mouth_unless_a_face_does() {
		let mut s = AppState::preview_sample(Tab::Home, ThemePreference::System, "ja-JP");
		use crate::source::{MOD, RUN};
		s.profiles[0].set(&[RUN, "microphoneEnabled"], true);
		s.profiles[0].set(&[RUN, MOD, "faceEnabled"], false);
		s.profiles[1].set(&[RUN, MOD, "headEnabled"], false);
		let now = Instant::now();
		let spoken = Figure {
			voice: Some(0.7),
			..Figure::default()
		};
		let face = Face {
			eyes: [1., 1.],
			brow: 0.,
			smile: 0.,
			mouth: 0.2,
		};
		let (a, b) = (s.capturers[0].id, s.capturers[1].id);
		s.sky.receive(vec![(a, Some(spoken))], now);
		assert_eq!(s.people(now)[0].mouth, Some((0.7, 0)));
		assert!(s.hears(&s.capturers[0]));
		s.sky.receive(
			vec![(
				b,
				Some(Figure {
					face: Some(face),
					..Figure::default()
				}),
			)],
			now,
		);
		let people = s.people(now);
		assert_eq!((people.len(), people[0].mouth), (1, Some((0.2, 1))));
	}

	#[test]
	fn a_lost_hand_lingers_and_then_disappears() {
		let mut s = AppState::preview_sample(Tab::Home, ThemePreference::System, "ja-JP");
		s.capturers.truncate(1);
		let (id, now) = (s.capturers[0].id, Instant::now());
		let seen = Figure {
			hands: [None, Some(vec![[1., 0.]; 21])],
			..Figure::default()
		};
		let ptr = seen.hands[1].as_ref().unwrap().as_ptr();
		s.sky.receive(vec![(id, Some(seen))], now);
		assert_eq!(s.people(now)[0].hands[1].as_ref().unwrap().0.points.as_ptr(), ptr);
		assert!(s.people(now)[0].hands[1].as_ref().unwrap().0.fresh);
		s.sky.receive(vec![(id, Some(Figure::default()))], now);
		assert!(!s.people(now)[0].hands[1].as_ref().unwrap().0.fresh);
		assert!(s.people(now + LINGER)[0].hands[1].is_none());
		let invalid = Figure { hands: [Some(vec![]), Some(vec![[0., 0.]; 20])], ..Figure::default() };
		s.sky.receive(vec![(id, Some(invalid))], now + LINGER);
		assert!(s.people(now + LINGER)[0].hands.iter().all(Option::is_none));
	}

	#[test]
	fn hands_out_of_view_are_not_a_problem_but_nobody_is() {
		let mut s = AppState::preview_sample(Tab::Home, ThemePreference::System, "ja-JP");
		s.capturers.truncate(1);
		let c = &mut s.capturers[0];
		c.health = Health::Live;
		c.seen = ["Head".to_string()].into();
		assert_eq!(s.condition(&s.capturers[0]), Condition::Good);
		s.capturers[0].seen.clear();
		assert_eq!(s.condition(&s.capturers[0]), Condition::Nobody);
		s.capturers[0].health = Health::Silent;
		s.capturers[0].age = Duration::from_secs(1);
		assert_eq!(s.condition(&s.capturers[0]), Condition::Preparing);
		s.capturers[0].age = GRACE;
		assert_eq!(s.condition(&s.capturers[0]), Condition::NoSignal);
	}
}
