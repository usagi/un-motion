//! 設定項目の表。画面と保存は、すべてこの表から決まる。

use crate::i18n::Msg;
use crate::source::{Engine, MOD, PIPE, RUN, Source};
use serde_json::Value as Json;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
	Input,
	Parts,
	Moves,
	Targets,
}

pub const SECTIONS: [(Section, Msg); 4] = [
	(Section::Input, Msg::SectionInput),
	(Section::Parts, Msg::SectionParts),
	(Section::Moves, Msg::SectionMoves),
	(Section::Targets, Msg::SectionTargets),
];

pub enum Kind {
	Slider {
		min: f64,
		max: f64,
		step: f64,
		default: f64,
		unit: Msg,
	},
	Switch {
		default: bool,
	},
	/// 値と名前。先頭が既定。
	Choice(&'static [(&'static str, Msg)]),
	/// 数で書く選択肢。先頭が既定で、0 は「書かない」。
	Number(&'static [(f64, Msg)]),
}

/// どの種類の元で意味があるか。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Only {
	Any,
	/// 体の動きが来る物。
	Body,
	/// 絵から推定する物。
	Picture,
}

/// 見せる条件。
#[derive(Clone, Copy)]
pub enum Needs {
	/// この項目が入っている時。
	On(&'static [&'static str]),
	/// この選択肢の項目が、どれかの値の時。
	Is(&'static [&'static str], &'static [&'static str]),
}

pub struct Knob {
	pub section: Section,
	pub only: Only,
	pub path: &'static [&'static str],
	pub label: Msg,
	pub note: Option<Msg>,
	pub kind: Kind,
	pub needs: Option<Needs>,
}

const EURO: &[&str] = &[RUN, MOD, "smoothingOneEuroEnabled"];
const EMA: &[&str] = &[RUN, MOD, "smoothingEmaEnabled"];
const ALPHA: &[&str] = &[RUN, MOD, "smoothingEmaAlpha"];
const PRESET: &[&str] = &[RUN, MOD, "smoothingPreset"];
const DENOISE: &[&str] = &[PIPE, "inputDenoiseMode"];
const RULES: &str = "postProcessRules";
const LOST_HANDS: &[&str; 4] = &[RUN, MOD, RULES, "lostSignalHandsBehavior"];
const LOST_ARMS: &[&str; 4] = &[RUN, MOD, RULES, "lostSignalArmsBehavior"];
const LOST_HEAD: &[&str; 4] = &[RUN, MOD, RULES, "lostSignalHeadBehavior"];

macro_rules! knob {
	($section:ident, $only:ident, $path:expr, $label:ident, $note:expr, $kind:expr, $needs:expr) => {
		Knob {
			section: Section::$section,
			only: Only::$only,
			path: &$path,
			label: Msg::$label,
			note: $note,
			kind: $kind,
			needs: $needs,
		}
	};
}

const fn slide(min: f64, max: f64, step: f64, default: f64, unit: Msg) -> Kind {
	Kind::Slider {
		min,
		max,
		step,
		default,
		unit,
	}
}

const ON: Kind = Kind::Switch { default: true };
const REST: (&str, Msg) = ("rest-pose", Msg::LostRest);
const DESK: (&str, Msg) = ("rest-pose", Msg::RestDesk);
const LAP: (&str, Msg) = ("rest-lap", Msg::RestLap);
const SIDE: (&str, Msg) = ("rest-side", Msg::RestSide);
const RELAX: (&str, Msg) = ("rest-pose", Msg::RestRelax);
const HOLD: (&str, Msg) = ("hold", Msg::LostHold);
const DROP: (&str, Msg) = ("drop", Msg::LostDrop);

pub const KNOBS: &[Knob] = &[
	knob!(
		Input,
		Any,
		[RUN, "microphoneGain"],
		KnobGain,
		Some(Msg::KnobGainNote),
		slide(0.1, 4., 0.1, 1., Msg::UnitTimes),
		None
	),
	knob!(Parts, Any, [RUN, MOD, "headEnabled"], PartHead, Some(Msg::PartHeadNote), ON, None),
	knob!(Parts, Any, [RUN, MOD, "faceEnabled"], PartFace, Some(Msg::PartFaceNote), ON, None),
	knob!(Parts, Body, [RUN, MOD, "armsIkEnabled"], PartArms, None, ON, None),
	knob!(
		Parts,
		Body,
		[RUN, MOD, "handsEnabled"],
		PartHands,
		Some(Msg::PartHandsNote),
		ON,
		None
	),
	knob!(Parts, Body, [RUN, MOD, "torsoEnabled"], PartTorso, None, ON, None),
	knob!(Parts, Body, [RUN, MOD, "legsEnabled"], PartLegs, Some(Msg::PartLegsNote), ON, None),
	knob!(Parts, Body, [RUN, MOD, "feetEnabled"], PartFeet, None, ON, None),
	knob!(
		Parts,
		Any,
		[RUN, MOD, "mirrorMode"],
		KnobMirror,
		None,
		Kind::Choice(&[
			("normal", Msg::MirrorOff),
			("mirror-output", Msg::MirrorOn),
			("swap-sides", Msg::MirrorSwap)
		]),
		None
	),
	knob!(
		Moves,
		Any,
		[RUN, MOD, "adaptiveMinCutoffHz"],
		KnobStill,
		Some(Msg::KnobStillNote),
		slide(0.1, 6., 0.05, 0.35, Msg::UnitPlain),
		Some(Needs::On(EURO))
	),
	knob!(
		Moves,
		Any,
		[RUN, MOD, "adaptiveBeta"],
		KnobFast,
		Some(Msg::KnobFastNote),
		slide(0., 1., 0.01, 0.08, Msg::UnitPlain),
		Some(Needs::On(EURO))
	),
	knob!(
		Moves,
		Any,
		[RUN, MOD, "smoothingConfidenceAdaptiveCutoff"],
		KnobUnsure,
		None,
		Kind::Switch { default: false },
		Some(Needs::On(EURO))
	),
	knob!(
		Moves,
		Picture,
		[RUN, MOD, "eyeOpenBias"],
		KnobEyes,
		Some(Msg::KnobEyesNote),
		slide(0., 1., 0.05, 0.5, Msg::UnitPlain),
		None
	),
	knob!(
		Moves,
		Body,
		[RUN, MOD, "torsoPitchScale"],
		KnobBend,
		Some(Msg::KnobBendNote),
		slide(0., 1., 0.05, 1., Msg::UnitPlain),
		None
	),
	knob!(
		Moves,
		Picture,
		[RUN, MOD, RULES, "leanScale"],
		KnobLean,
		Some(Msg::KnobLeanNote),
		slide(0., 2., 0.1, 1., Msg::UnitTimes),
		Some(Needs::On(&[RUN, MOD, "torsoEnabled"]))
	),
	knob!(
		Moves,
		Picture,
		[RUN, MOD, RULES, "signs"],
		KnobSigns,
		Some(Msg::KnobSignsNote),
		ON,
		None
	),
	knob!(Moves, Picture, *LOST_HEAD, LostHead, None, Kind::Choice(&[HOLD, REST, DROP]), None),
	knob!(
		Moves,
		Picture,
		[RUN, MOD, RULES, "lostSignalHeadHoldSeconds"],
		WaitHead,
		Some(Msg::WaitNote),
		slide(0., 30., 0.5, 8.2, Msg::UnitSecond),
		Some(Needs::Is(LOST_HEAD, &["hold"]))
	),
	knob!(
		Moves,
		Picture,
		*LOST_ARMS,
		LostArms,
		Some(Msg::LostArmsNote),
		Kind::Choice(&[DESK, LAP, SIDE, HOLD, DROP]),
		None
	),
	knob!(
		Moves,
		Picture,
		[RUN, MOD, RULES, "lostSignalArmsHoldSeconds"],
		WaitArms,
		Some(Msg::WaitNote),
		slide(0., 30., 0.5, 8.2, Msg::UnitSecond),
		Some(Needs::Is(LOST_ARMS, &["hold"]))
	),
	knob!(
		Moves,
		Picture,
		*LOST_HANDS,
		LostHands,
		None,
		Kind::Choice(&[RELAX, HOLD, DROP]),
		None
	),
	knob!(
		Moves,
		Picture,
		[RUN, MOD, RULES, "lostSignalHandsHoldSeconds"],
		WaitHands,
		Some(Msg::WaitNote),
		slide(0., 30., 0.5, 8.2, Msg::UnitSecond),
		Some(Needs::Is(LOST_HANDS, &["hold"]))
	),
	knob!(
		Moves,
		Picture,
		[RUN, MOD, "minLandmarkConfidence"],
		KnobSure,
		Some(Msg::KnobSureNote),
		slide(0.1, 0.95, 0.05, 0.55, Msg::UnitPlain),
		None
	),
	knob!(
		Moves,
		Picture,
		[RUN, MOD, "cameraDiagonalViewAngleDeg"],
		KnobAngle,
		Some(Msg::KnobAngleNote),
		slide(40., 150., 1., 70., Msg::UnitDegree),
		None
	),
	knob!(
		Moves,
		Picture,
		[PIPE, "inputDenoiseMode"],
		KnobClean,
		Some(Msg::KnobCleanNote),
		Kind::Choice(&[("off", Msg::ChoiceOff), ("temporal-iir", Msg::ChoiceOn)]),
		None
	),
	knob!(
		Moves,
		Picture,
		[PIPE, "inputDenoiseTemporalIirHz"],
		KnobCleanAmount,
		Some(Msg::KnobCleanAmountNote),
		slide(1., 32., 0.5, 10., Msg::UnitPlain),
		Some(Needs::On(DENOISE))
	),
	knob!(
		Moves,
		Picture,
		[RUN, "mediaPipeInferenceFps"],
		KnobLimit,
		Some(Msg::KnobLimitNote),
		Kind::Number(&[
			(0., Msg::LimitNone),
			(60., Msg::Rate60),
			(45., Msg::Rate45),
			(30., Msg::Rate30),
			(24., Msg::Rate24)
		]),
		None
	),
	knob!(
		Moves,
		Picture,
		[RUN, "mediaPipeReuseStillHands"],
		KnobRest,
		Some(Msg::KnobRestNote),
		ON,
		None
	),
	knob!(
		Moves,
		Picture,
		[RUN, "mediaPipeNumThreads"],
		KnobThreads,
		Some(Msg::KnobThreadsNote),
		Kind::Number(&[(0., Msg::ThreadsTogether), (1., Msg::ThreadsInTurn)]),
		None
	),
	knob!(
		Targets,
		Body,
		[RUN, "vrcOscSendOnlyWhenVrchatRunning"],
		KnobVrcOnly,
		None,
		ON,
		Some(Needs::On(&[RUN, "vrcOscEnabled"]))
	),
];

impl Knob {
	pub fn number(&self, p: &Source) -> f64 {
		match self.kind {
			Kind::Slider { min, max, default, .. } => p.number(self.path).unwrap_or(default).clamp(min, max),
			Kind::Number(_) => p.number(self.path).unwrap_or(0.),
			_ => 0.,
		}
	}

	pub fn on(&self, p: &Source) -> bool {
		p.flag(self.path).unwrap_or(matches!(self.kind, Kind::Switch { default: true }))
	}

	pub fn chosen(&self, p: &Source) -> usize {
		match self.kind {
			Kind::Choice(list) => list.iter().position(|(value, _)| *value == p.text(self.path)).unwrap_or(0),
			Kind::Number(list) => list
				.iter()
				.position(|(value, _)| (value - self.number(p)).abs() < 0.5)
				.unwrap_or(usize::MAX),
			_ => 0,
		}
	}

	pub fn shown(&self, p: &Source) -> bool {
		let engine = p.engine();
		let fits = match self.only {
			Only::Any => engine != Engine::Mic,
			Only::Body => !matches!(engine, Engine::Mic | Engine::Phone),
			Only::Picture => p.sees(),
		};
		fits && match self.needs {
			None => true,
			Some(Needs::On(path)) => match p.get(path) {
				Some(Json::Bool(on)) => *on,
				Some(Json::String(value)) => value != "off",
				_ if path == EURO => smoothing(p) == Some(SMOOTH_AUTO),
				_ => KNOBS
					.iter()
					.any(|k| k.path == path && matches!(k.kind, Kind::Switch { default: true })),
			},
			Some(Needs::Is(path, values)) => KNOBS
				.iter()
				.any(|k| k.path == path && matches!(k.kind, Kind::Choice(list) if values.contains(&list[k.chosen(p)].0))),
		}
	}

	pub fn is_default(&self, p: &Source) -> bool {
		match self.kind {
			Kind::Slider { default, step, .. } => (self.number(p) - default).abs() < step * 0.5,
			_ => true,
		}
	}

	/// つまみの位置（0〜1）から値を決めて書く。
	pub fn slide_to(&self, p: &mut Source, at: f64) {
		if let Kind::Slider { min, max, .. } = self.kind {
			self.put(p, min + (max - min) * at.clamp(0., 1.));
		}
	}

	pub fn nudge(&self, p: &mut Source, steps: f64) {
		if let Kind::Slider { step, .. } = self.kind {
			self.put(p, self.number(p) + step * steps);
		}
	}

	fn put(&self, p: &mut Source, value: f64) {
		if let Kind::Slider { min, max, step, .. } = self.kind {
			let round = ((value / step).round() * step * 1000.).round() / 1000.;
			p.set(self.path, round.clamp(min, max));
		}
	}

	pub fn reset(&self, p: &mut Source) {
		p.remove(self.path);
	}

	pub fn toggle(&self, p: &mut Source) {
		let next = !self.on(p);
		p.set(self.path, next);
	}

	pub fn choose(&self, p: &mut Source, index: usize) {
		match self.kind {
			Kind::Choice(list) => {
				if let Some((value, _)) = list.get(index) {
					p.set(self.path, *value);
				}
			}
			Kind::Number(list) => match list.get(index) {
				Some((0., _)) => p.remove(self.path),
				Some((value, _)) => p.set(self.path, *value as u32),
				None => {}
			},
			_ => {}
		}
	}
}

pub const SMOOTH: [Msg; 5] = [Msg::ChoiceOff, Msg::SmoothLow, Msg::SmoothMiddle, Msg::SmoothHigh, Msg::ChoiceAuto];
pub const SMOOTH_AUTO: usize = 4;
const ALPHAS: [f64; 3] = [0.7, 0.45, 0.25];

/// いま効いているなめらかさ。本体は、個別の指定を以前の `smoothingPreset` より優先する。
/// 5つのどれとも違う組み合わせなら `None`。
pub fn smoothing(p: &Source) -> Option<usize> {
	let on = |path| p.flag(path).unwrap_or(false);
	match (on(EMA), on(EURO)) {
		(true, false) => {
			let alpha = p.number(ALPHA).unwrap_or(0.45);
			ALPHAS.iter().position(|a| (a - alpha).abs() < 0.01).map(|i| i + 1)
		}
		(false, true) => Some(SMOOTH_AUTO),
		(true, true) => None,
		(false, false) => Some(match p.text(PRESET).to_ascii_lowercase().as_str() {
			"low" => 1,
			"medium" => 2,
			"high" => 3,
			"adaptive" => SMOOTH_AUTO,
			_ => 0,
		}),
	}
}

pub fn set_smoothing(p: &mut Source, choice: usize) {
	p.remove(PRESET);
	p.set(EMA, (1..=3).contains(&choice));
	p.set(EURO, choice == SMOOTH_AUTO);
	if let Some(alpha) = choice.checked_sub(1).and_then(|i| ALPHAS.get(i)) {
		p.set(ALPHA, *alpha);
	}
}

/// 軽さの3択。左ほど動きが細かく、右ほど CPU が空く。
pub const EFFORT: [Msg; 3] = [Msg::EffortFine, Msg::EffortMiddle, Msg::EffortLight];
const LIMIT: &[&str] = &[RUN, "mediaPipeInferenceFps"];
const STILL: &[&str] = &[RUN, "mediaPipeReuseStillHands"];

/// いまの軽さ。3つのどれとも違う組み合わせなら `None`。
pub fn effort(p: &Source) -> Option<usize> {
	match (p.flag(STILL).unwrap_or(true), p.number(LIMIT)) {
		(false, None) => Some(0),
		(true, None) => Some(1),
		(true, Some(30.)) => Some(2),
		_ => None,
	}
}

pub fn set_effort(p: &mut Source, choice: usize) {
	match choice {
		0 => p.set(STILL, false),
		_ => p.remove(STILL),
	}
	match choice {
		2 => p.set(LIMIT, 30),
		_ => p.remove(LIMIT),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn knob(name: &str) -> &'static Knob {
		KNOBS.iter().find(|k| k.path.last() == Some(&name)).unwrap()
	}

	#[test]
	fn effort_is_read_back_and_own_values_are_kept_apart() {
		let mut p = Source::create("a".into(), "a");
		assert_eq!(effort(&p), Some(1));
		for choice in [0, 2, 1] {
			set_effort(&mut p, choice);
			assert_eq!(effort(&p), Some(choice));
		}
		p.set(LIMIT, 45);
		assert_eq!(effort(&p), None);
	}

	#[test]
	fn every_item_is_a_setting_the_engine_knows() {
		for knob in KNOBS {
			let mut p = Source::create("a".into(), "a");
			let before = p.profile().unwrap();
			match knob.kind {
				Kind::Slider { .. } => knob.slide_to(&mut p, 0.9),
				Kind::Switch { .. } => knob.toggle(&mut p),
				Kind::Choice(_) | Kind::Number(_) => knob.choose(&mut p, 1),
			}
			// 綴りが違えば、読み直した時に消えて元と同じになる。
			assert_ne!(p.profile().unwrap(), before, "{:?}", knob.path);
		}
	}

	#[test]
	fn smoothing_shows_what_is_really_in_effect() {
		let mut p = Source::create("a".into(), "a");
		assert_eq!(smoothing(&p), Some(SMOOTH_AUTO));
		p.set(PRESET, "low");
		// 個別の指定が勝つので、以前の指定を変えただけでは「弱め」にならない。
		assert_eq!(smoothing(&p), Some(SMOOTH_AUTO));
		assert!(knob("adaptiveBeta").shown(&p));
		for choice in 0..SMOOTH.len() {
			set_smoothing(&mut p, choice);
			assert_eq!(smoothing(&p), Some(choice));
		}
		set_smoothing(&mut p, 2);
		assert!(!knob("adaptiveBeta").shown(&p));
	}

	#[test]
	fn the_wait_is_offered_only_where_it_works() {
		let mut p = Source::create("a".into(), "a");
		let shown = |p: &Source| ["Head", "Arms", "Hands"].map(|part| knob(&format!("lostSignal{part}HoldSeconds")).shown(p));
		assert_eq!(shown(&p), [true, false, false]);
		p.set(LOST_HEAD, "rest-pose");
		p.set(LOST_ARMS, "hold");
		p.set(LOST_HANDS, "hold");
		assert_eq!(shown(&p), [false, true, true]);
		let arms = knob("lostSignalArmsHoldSeconds");
		assert!(arms.is_default(&p));
		arms.nudge(&mut p, -1.);
		assert_eq!(arms.number(&p), 7.5);
		p.set_engine(Engine::Phone);
		assert_eq!(shown(&p), [false; 3]);
	}

	#[test]
	fn leaning_is_offered_while_the_body_is_sent() {
		let mut p = Source::create("a".into(), "a");
		let torso: &[&str] = &[RUN, MOD, "torsoEnabled"];
		// 以前の設定には、この項目が書かれていないことがある。
		p.set(torso, Json::Null);
		assert!(knob("leanScale").shown(&p) && knob("leanScale").is_default(&p));
		p.set(torso, false);
		assert!(!knob("leanScale").shown(&p));
	}

	#[test]
	fn items_follow_the_kind_of_source() {
		let mut p = Source::create("a".into(), "a");
		p.set_engine(Engine::Phone);
		assert!(knob("faceEnabled").shown(&p) && !knob("handsEnabled").shown(&p) && !knob("eyeOpenBias").shown(&p));
		p.set_engine(Engine::Mic);
		assert!(!knob("faceEnabled").shown(&p));
	}
}
