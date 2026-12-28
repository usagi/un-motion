//! Unity の `.anim`。人の形の動き（マッスル）として読み書きする。
//!
//! 棒人間の体の重心と向きを `RootT` と `RootQ` に、関節の回転をマッスルに直す。どちらも Unity の結果に合わせてある。
//! 表情は、`Body` という名前のメッシュの、ARKit の名前のシェイプキーに書く。

use std::collections::HashMap;
use std::fmt::Write;

use anyhow::{bail, ensure};

use crate::{
	moves::{
		BODY, CHEST, FOOT, HAND, HEAD, HIPS, JOINTS, LOWER_ARM, LOWER_LEG, Moves, NEAR, NECK, RATE, RIGHT, SHOULDER, SPINE, Shot, TOES,
		UPPER_ARM, UPPER_CHEST, UPPER_LEG, arkit, canonical,
	},
	muscles::AXES,
	quat::{Q, STILL, V, about, add, cross, dot, from_axes, inverse, mul, normal, sub, turn, unit},
};

const ANIMATOR: u32 = 95;
const SKINNED_MESH: u32 = 137;
const ROOT: [&str; 7] = ["RootT.x", "RootT.y", "RootT.z", "RootQ.x", "RootQ.y", "RootQ.z", "RootQ.w"];
/// 目のマッスルが、いっぱいになる角度（度）。人の目の角度で、アバターの目が回る角度ではない。
const EYES: [(&str, bool, f32); 4] = [
	("Left Eye Down-Up", true, 25.),
	("Left Eye In-Out", false, -30.),
	("Right Eye Down-Up", true, 25.),
	("Right Eye In-Out", false, 30.),
];
const SHAPE: &str = "blendShape.";
/// 曲線を間引く時に許すずれ。マッスルで 0.05 度ほど、位置で 0.5 mm ほど。
const SLACK: f32 = 5e-4;
/// 回転の半分は、先の骨に受け持たせる。Unity の決まった値。
const SHARE: f32 = 0.5;
const MAX_SECONDS: f32 = 6. * 3600.;

/// ひねり、横の振り、縦の振り（度）。
fn angles(joint: usize, q: Q) -> [f32; 3] {
	let axes = &AXES[joint];
	let r = mul(mul(inverse(axes.pre), q), axes.post);
	let twist = unit([r[0], 0., 0., r[3]]);
	let swing = mul(r, inverse(twist));
	let half = [twist[0].atan2(twist[3]), swing[1].atan2(swing[3]), swing[2].atan2(swing[3])];
	[0, 1, 2].map(|i| wrap(2. * half[i].to_degrees() * axes.sign[i]))
}

fn wrap(angle: f32) -> f32 {
	angle - (angle / 360.).round() * 360.
}

fn turned(joint: usize, angles: [f32; 3]) -> Q {
	let axes = &AXES[joint];
	let half = [0, 1, 2].map(|i| (angles[i] * axes.sign[i]).to_radians() * 0.5);
	let swing = unit([0., half[1].tan(), half[2].tan(), 1.]);
	unit(mul(mul(axes.pre, mul(swing, about(0, half[0] * 2.))), inverse(axes.post)))
}

/// 骨の伸びる向き。
fn along(joint: usize) -> V {
	turn(AXES[joint].post, [1., 0., 0.])
}

fn around(axis: V, degrees: f32) -> Q {
	let (s, w) = (degrees.to_radians() * 0.5).sin_cos();
	[axis[0] * s, axis[1] * s, axis[2] * s, w]
}

/// 肩、ひじ、手首の並び。脚も同じ。
const LIMBS: [[usize; 3]; 4] = [
	[UPPER_ARM, LOWER_ARM, HAND],
	[UPPER_ARM + RIGHT, LOWER_ARM + RIGHT, HAND + RIGHT],
	[UPPER_LEG, LOWER_LEG, FOOT],
	[UPPER_LEG + RIGHT, LOWER_LEG + RIGHT, FOOT + RIGHT],
];

/// Unity の手足は、ひじとひざが 1 方向にしか曲がらず、手首と足首はひねれない。
/// 同じ姿勢のまま、余りを上腕と前腕のひねりへ移す。`bend` は、前のコマで曲がっていた向き。
fn to_hinges(joints: &mut [Q; JOINTS], bends: &mut [Option<V>; 4]) {
	// 肩もひねれない。上腕へ移す。
	for (shoulder, arm) in [(SHOULDER, UPPER_ARM), (SHOULDER + RIGHT, UPPER_ARM + RIGHT)] {
		let axes = &AXES[shoulder];
		let r = mul(mul(inverse(axes.pre), joints[shoulder]), axes.post);
		let twist = mul(mul(axes.post, unit([r[0], 0., 0., r[3]])), inverse(axes.post));
		joints[shoulder] = mul(joints[shoulder], inverse(twist));
		joints[arm] = mul(twist, joints[arm]);
	}
	for ([upper, lower, end], bend) in LIMBS.into_iter().zip(bends) {
		let hand = mul(mul(inverse(AXES[end].pre), joints[end]), AXES[end].post);
		let twist = unit([hand[0], 0., 0., hand[3]]);
		let twist = mul(mul(AXES[end].pre, twist), inverse(AXES[end].pre));
		joints[lower] = mul(joints[lower], twist);
		joints[end] = mul(inverse(twist), joints[end]);

		let axis = along(upper);
		let flat = |v: V| sub(v, axis.map(|c| c * dot(v, axis)));
		// 決まった向きへ曲げた時の、前腕の向き。
		let hinge = normal(flat(turn(turned(lower, [0.; 3]), along(lower))));
		let now = flat(turn(joints[lower], along(lower)));
		let size = dot(now, now).sqrt();
		let mut to = bend.unwrap_or(hinge);
		if size > 1e-6 {
			let mut toward = now.map(|c| c / size);
			// 伸ばしきった所で少し反っても、腕を裏返さない。
			if size < 0.35 && dot(toward, to) < -0.5 {
				toward = toward.map(|c| -c);
			}
			// ほとんど伸びている時は、曲がる向きが分からない。前の向きを使う。
			let x = (size / 0.1).min(1.);
			let x = x * x * (3. - 2. * x);
			let mixed = add(toward.map(|c| c * x), to.map(|c| c * (1. - x)));
			if dot(mixed, mixed) > 1e-6 {
				to = normal(mixed);
			}
		}
		*bend = Some(to);
		let angle = dot(cross(hinge, to), axis).atan2(dot(hinge, to)).to_degrees();
		let extra = around(axis, angle);
		joints[upper] = mul(joints[upper], extra);
		joints[lower] = mul(inverse(extra), joints[lower]);
	}
}

/// 腕と脚のひねりを、先の骨と分け合う。
fn share_twist(joints: &mut [Q; JOINTS], twists: &[f32; JOINTS]) {
	for limb in LIMBS {
		for pair in limb.windows(2) {
			let angle = twists[pair[0]] * AXES[pair[0]].sign[0] * SHARE;
			let part = around(along(pair[0]), angle);
			joints[pair[0]] = mul(joints[pair[0]], inverse(part));
			joints[pair[1]] = mul(part, joints[pair[1]]);
		}
	}
}

/// 腰を原点に置いた体の、重心と向き。
struct Frame {
	center: V,
	turn: Q,
}

fn frame(joints: &[Q; JOINTS]) -> Frame {
	let mut world = [([0.; 3], STILL); JOINTS];
	for (n, joint) in BODY.iter().enumerate() {
		if let Some(p) = joint.parent {
			let (at, q) = world[p];
			world[n] = (add(at, turn(q, joint.at)), mul(q, joints[n]));
		}
	}
	let at = |n: usize| world[n].0;
	let mean = |list: &[usize]| list.iter().fold([0.; 3], |sum, n| add(sum, at(*n))).map(|c| c / list.len() as f32);
	let mut parts = vec![
		(24., mean(&[SPINE, UPPER_LEG, UPPER_LEG + RIGHT])),
		(5., mean(&[SPINE, CHEST])),
		(24., mean(&[CHEST, UPPER_CHEST])),
		(24., mean(&[UPPER_CHEST, NECK, SHOULDER, SHOULDER + RIGHT])),
		(2., mean(&[NECK, HEAD])),
		(8., at(HEAD)),
	];
	for side in [0, RIGHT] {
		// 左の上腕だけ、付け根に寄っている。Unity がそう数えている。
		let near = if side == 0 { 0.125 } else { 0.5 };
		let arm = sub(at(LOWER_ARM + side), at(UPPER_ARM + side)).map(|c| c * near);
		parts.extend([
			(1., mean(&[SHOULDER + side, UPPER_ARM + side])),
			(4., add(at(UPPER_ARM + side), arm)),
			(3., mean(&[LOWER_ARM + side, HAND + side])),
			(1., at(HAND + side)),
			(20., mean(&[UPPER_LEG + side, LOWER_LEG + side])),
			(8., mean(&[LOWER_LEG + side, FOOT + side])),
			(1.6, at(FOOT + side)),
			(0.4, at(TOES + side)),
		]);
	}
	let all: f32 = parts.iter().map(|p| p.0).sum();
	let center = parts.iter().fold([0.; 3], |sum, (mass, at)| add(sum, at.map(|c| c * mass / all)));
	let pair = |a: usize| (at(a), at(a + RIGHT));
	let ((la, ra), (ll, rl)) = (pair(UPPER_ARM), pair(UPPER_LEG));
	let up = normal(sub(add(la, ra), add(ll, rl)));
	let right = add(sub(ra, la), sub(rl, ll));
	let front = normal(cross(right, up));
	Frame {
		center,
		turn: from_axes(cross(up, front), up, front),
	}
}

/// 棒人間の立ち姿。Unity の位置は、この重心の高さを 1 とする。
fn rest() -> (Frame, f32) {
	let rest = frame(&[STILL; JOINTS]);
	let size = rest.center[1] + BODY[HIPS].at[1];
	(rest, size)
}

pub(crate) fn write(moves: &Moves) -> anyhow::Result<Vec<u8>> {
	let count = moves.shots.len();
	let (rest, size) = rest();
	let known: [bool; JOINTS] = std::array::from_fn(|n| moves.shots.iter().any(|s| s.joints[n].is_some()));
	// 名前、種類、値。
	let mut curves: Vec<(String, u32, Vec<f32>)> = Vec::new();
	let mut root = [const { Vec::new() }; 7];
	let mut muscles: [[Vec<f32>; 3]; JOINTS] = std::array::from_fn(|_| std::array::from_fn(|_| Vec::with_capacity(count)));
	let mut bends = [None; 4];
	for shot in &moves.shots {
		let mut joints = shot.joints.map(|q| q.unwrap_or(STILL));
		let hips = std::mem::replace(&mut joints[HIPS], STILL);
		to_hinges(&mut joints, &mut bends);
		let body = frame(&joints);
		let place = add(shot.place.unwrap_or_default(), BODY[HIPS].at);
		let center = add(place, turn(hips, body.center)).map(|c| c / size);
		let mut q = mul(mul(hips, body.turn), inverse(rest.turn));
		if let Some(last) = root[3..].iter().map(|r| r.last().copied()).collect::<Option<Vec<f32>>>()
			&& last.iter().zip(&q).map(|(a, b)| a * b).sum::<f32>() < 0.
		{
			q = q.map(|v| -v);
		}
		for (curve, value) in root.iter_mut().zip(center.into_iter().chain(q)) {
			curve.push(value);
		}
		for (n, joint) in muscles.iter_mut().enumerate() {
			let angles = angles(n, joints[n]);
			for ((values, muscle), angle) in joint.iter_mut().zip(AXES[n].muscles).zip(angles) {
				let Some((_, low, high)) = muscle else { continue };
				// 1 周の境目で飛ばないように、前のコマに近い方を取る。
				let to_angle = |v: f32| if v < 0. { -v * low } else { v * high };
				let before = values.last().map_or(0., |v| to_angle(*v));
				let angle = angle + ((before - angle) / 360.).round() * 360.;
				values.push(if angle < 0. { -angle / low } else { angle / high });
			}
		}
	}
	for (name, values) in ROOT.into_iter().zip(root) {
		curves.push((name.into(), ANIMATOR, values));
	}
	for (n, joint) in muscles.into_iter().enumerate().filter(|(n, _)| known[*n]) {
		for (values, muscle) in joint.into_iter().zip(AXES[n].muscles) {
			if let Some((name, ..)) = muscle {
				curves.push((name.into(), ANIMATOR, values));
			}
		}
	}
	if let Some(looks) = moves.shots.iter().map(|s| s.look).collect::<Option<Vec<_>>>() {
		for (name, up, full) in EYES {
			let values = looks.iter().map(|[x, y, z]| {
				let angle = if up { y.clamp(-1., 1.).asin() } else { x.atan2(*z) };
				(angle.to_degrees() / full).clamp(-1., 1.)
			});
			curves.push((name.into(), ANIMATOR, values.collect()));
		}
	}
	for (n, name) in moves.faces.iter().enumerate() {
		if let Some(name) = arkit(name) {
			let values = moves.shots.iter().map(|s| s.faces[n] * 100.).collect();
			curves.push((format!("{SHAPE}{name}"), SKINNED_MESH, values));
		}
	}
	text(&curves, moves.rate as f32, count)
}

fn text(curves: &[(String, u32, Vec<f32>)], rate: f32, count: usize) -> anyhow::Result<Vec<u8>> {
	let mut out = String::from(
		"%YAML 1.1\n%TAG !u! tag:unity3d.com,2011:\n--- !u!74 &7400000\nAnimationClip:\n  m_ObjectHideFlags: 0\n  \
		 m_CorrespondingSourceObject: {fileID: 0}\n  m_PrefabInstance: {fileID: 0}\n  m_PrefabAsset: {fileID: 0}\n  m_Name: motion\n  \
		 serializedVersion: 6\n  m_Legacy: 0\n  m_Compressed: 0\n  m_UseHighQualityCurve: 1\n  m_RotationCurves: []\n  \
		 m_CompressedRotationCurves: []\n  m_EulerCurves: []\n  m_PositionCurves: []\n  m_ScaleCurves: []\n  m_FloatCurves:\n",
	);
	for (name, class, values) in curves {
		let slack = if *class == SKINNED_MESH { SLACK * 200. } else { SLACK };
		out.push_str("  - curve:\n      serializedVersion: 2\n      m_Curve:\n");
		let keys = thin(values, slack);
		let slope = |a: usize, b: usize| (values[keys[b]] - values[keys[a]]) / (keys[b] - keys[a]) as f32 * rate;
		for (n, key) in keys.iter().enumerate() {
			let into = if n > 0 { slope(n - 1, n) } else { 0. };
			let away = if n + 1 < keys.len() { slope(n, n + 1) } else { 0. };
			// 69 は、両側ともまっすぐつなぐ印。
			write!(
				out,
				"      - serializedVersion: 3\n        time: {:.6}\n        value: {:.6}\n        inSlope: {into:.5}\n        \
				 outSlope: {away:.5}\n        tangentMode: 69\n        weightedMode: 0\n        inWeight: 0\n        outWeight: 0\n",
				*key as f32 / rate,
				values[*key],
			)?;
		}
		let path = if *class == SKINNED_MESH { "Body" } else { "" };
		write!(
			out,
			"      m_PreInfinity: 2\n      m_PostInfinity: 2\n      m_RotationOrder: 4\n    attribute: {name}\n    path: {path}\n    \
			 classID: {class}\n    script: {{fileID: 0}}\n"
		)?;
	}
	let end = count.saturating_sub(1) as f32 / rate;
	write!(
		out,
		"  m_PPtrCurves: []\n  m_SampleRate: {rate}\n  m_WrapMode: 0\n  m_Bounds:\n    m_Center: {{x: 0, y: 0, z: 0}}\n    \
		 m_Extent: {{x: 0, y: 0, z: 0}}\n  m_ClipBindingConstant:\n    genericBindings: []\n    pptrCurveMapping: []\n  \
		 m_AnimationClipSettings:\n    serializedVersion: 2\n    m_AdditiveReferencePoseClip: {{fileID: 0}}\n    \
		 m_AdditiveReferencePoseTime: 0\n    m_StartTime: 0\n    m_StopTime: {end:.6}\n    m_OrientationOffsetY: 0\n    m_Level: 0\n    \
		 m_CycleOffset: 0\n    m_HasAdditiveReferencePose: 0\n    m_LoopTime: 0\n    m_LoopBlend: 0\n    m_LoopBlendOrientation: 1\n    \
		 m_LoopBlendPositionY: 1\n    m_LoopBlendPositionXZ: 1\n    m_KeepOriginalOrientation: 1\n    m_KeepOriginalPositionY: 1\n    \
		 m_KeepOriginalPositionXZ: 1\n    m_HeightFromFeet: 0\n    m_Mirror: 0\n  m_EditorCurves: []\n  m_EulerEditorCurves: []\n  \
		 m_HasGenericRootTransform: 0\n  m_HasMotionFloatCurves: 0\n  m_Events: []\n"
	)?;
	Ok(out.into_bytes())
}

/// まっすぐつないでも `slack` より外れない点だけを残す。
fn thin(values: &[f32], slack: f32) -> Vec<usize> {
	const REACH: usize = 120;
	let last = values.len().saturating_sub(1);
	let mut keys = vec![0];
	let mut from = 0;
	while from < last {
		let mut to = from + 1;
		// 起点から見た傾きの幅を、点ごとに狭めていく。
		let (mut low, mut high) = (f32::MIN, f32::MAX);
		for n in from + 1..=last.min(from + REACH) {
			let (rise, run) = (values[n] - values[from], (n - from) as f32);
			if (low..=high).contains(&(rise / run)) {
				to = n;
			}
			(low, high) = (low.max((rise - slack) / run), high.min((rise + slack) / run));
			if low > high {
				break;
			}
		}
		keys.push(to);
		from = to;
	}
	keys
}

#[derive(Clone, Copy, Default)]
struct Key {
	time: f32,
	value: f32,
	into: f32,
	away: f32,
	/// 傾きの届く長さ。使わない側は 1/3 と同じ。
	weights: [f32; 2],
	weighted: u8,
}

impl Key {
	/// 手前へ（0）、先へ（1）の重み。
	fn weight(&self, side: usize) -> Option<f32> {
		(self.weighted & (1 << side) != 0).then(|| self.weights[side].clamp(0., 1.))
	}
}

#[derive(Default)]
struct Curve {
	name: String,
	class: u32,
	keys: Vec<Key>,
}

impl Curve {
	fn at(&self, time: f32) -> f32 {
		let next = self.keys.partition_point(|k| k.time <= time);
		let a = self.keys[next.saturating_sub(1)];
		let Some(b) = self.keys.get(next).filter(|_| next > 0) else {
			return a.value;
		};
		// 傾きが無限なら、次の点まで変わらない。
		if !a.away.is_finite() || !b.into.is_finite() {
			return a.value;
		}
		let span = b.time - a.time;
		let x = (time - a.time) / span;
		if a.weight(1).or(b.weight(0)).is_some() {
			let (out, into) = (a.weight(1).unwrap_or(1. / 3.), b.weight(0).unwrap_or(1. / 3.));
			let along = |t: f32, p: [f32; 4]| {
				let u = 1. - t;
				u * u * u * p[0] + 3. * u * u * t * p[1] + 3. * u * t * t * p[2] + t * t * t * p[3]
			};
			// 時刻は t と共に増えるので、半分ずつ狭める。
			let (mut low, mut high) = (0_f32, 1_f32);
			for _ in 0..24 {
				let t = (low + high) / 2.;
				if along(t, [0., out, 1. - into, 1.]) < x {
					low = t
				} else {
					high = t
				}
			}
			let values = [a.value, a.value + out * span * a.away, b.value - into * span * b.into, b.value];
			return along((low + high) / 2., values);
		}
		let (x2, x3) = (x * x, x * x * x);
		(2. * x3 - 3. * x2 + 1.) * a.value + (x3 - 2. * x2 + x) * span * a.away + (3. * x2 - 2. * x3) * b.value + (x3 - x2) * span * b.into
	}
}

fn curves(text: &str) -> anyhow::Result<(Vec<Curve>, f32)> {
	ensure!(text.starts_with("%YAML"), "only Unity's text form can be read");
	let (mut out, mut section, mut stop): (Vec<Curve>, _, _) = (Vec::new(), "", 0.);
	for line in text.lines() {
		let item = line.trim_start();
		let deep = line.len() - item.len();
		let item = item.strip_prefix("- ").unwrap_or(item);
		let Some((name, value)) = item.split_once(':') else { continue };
		let value = value.trim();
		if deep == 2 && !line.trim_start().starts_with('-') {
			section = name;
			continue;
		}
		if name == "m_StopTime" {
			stop = value.parse()?;
		}
		if section != "m_FloatCurves" {
			continue;
		}
		if name == "curve" {
			out.push(Curve::default());
		}
		let Some(curve) = out.last_mut() else { continue };
		match name {
			"attribute" => curve.name = value.trim_matches(['"', '\'']).to_string(),
			"classID" => curve.class = value.parse()?,
			"time" => curve.keys.push(Key {
				time: value.parse()?,
				..Key::default()
			}),
			"weightedMode" => {
				if let Some(key) = curve.keys.last_mut() {
					key.weighted = value.parse()?;
				}
			}
			"value" | "inSlope" | "outSlope" | "inWeight" | "outWeight" => {
				let Some(key) = curve.keys.last_mut() else { continue };
				let value = value.parse()?;
				match name {
					"value" => key.value = value,
					"inSlope" => key.into = value,
					"inWeight" => key.weights[0] = value,
					"outWeight" => key.weights[1] = value,
					_ => key.away = value,
				}
			}
			_ => {}
		}
	}
	out.retain(|c| !c.keys.is_empty());
	let fine = |k: &Key| k.time.is_finite() && k.value.is_finite();
	ensure!(
		out.iter()
			.all(|c| c.keys.iter().all(fine) && c.keys.is_sorted_by(|a, b| a.time <= b.time)),
		"the file is broken"
	);
	Ok((out, stop))
}

pub(crate) fn read(bytes: &[u8]) -> anyhow::Result<Moves> {
	let (curves, stop) = curves(&String::from_utf8_lossy(bytes))?;
	let body: HashMap<&str, &Curve> = curves
		.iter()
		.filter(|c| c.class == ANIMATOR)
		.map(|c| (c.name.as_str(), c))
		.collect();
	let muscles: [[Option<&Curve>; 3]; JOINTS] =
		std::array::from_fn(|n| AXES[n].muscles.map(|m| m.and_then(|(name, ..)| body.get(name).copied())));
	let known: [bool; JOINTS] = std::array::from_fn(|n| muscles[n].iter().any(Option::is_some));
	let root = ROOT.map(|name| body.get(name).copied());
	let eyes = EYES.map(|(name, ..)| body.get(name).copied());
	let mut moves = Moves {
		rate: f64::from(RATE),
		..Moves::default()
	};
	let mut faces: Vec<&Curve> = Vec::new();
	for curve in &curves {
		if let Some(name) = curve.name.strip_prefix(SHAPE).filter(|n| arkit(n).is_some())
			&& !moves.faces.contains(&canonical(name))
		{
			moves.faces.push(canonical(name));
			faces.push(curve);
		}
	}
	let turns = root[3..].iter().all(Option::is_some);
	if !known.contains(&true) && !turns && faces.is_empty() && eyes.iter().all(Option::is_none) {
		bail!("the file has no human motion");
	}
	let (rest, size) = rest();
	let last = curves.iter().filter_map(|c| c.keys.last()).map(|k| k.time).fold(stop, f32::max);
	ensure!((0. ..=MAX_SECONDS).contains(&last), "the motion is too long");
	// 1 つの姿勢だけのファイルは、しばらくその姿勢でいる。
	let end = if last > 0. { last } else { 1. };
	for n in 0..=(f64::from(end) * moves.rate + NEAR).floor() as usize {
		let time = (n as f64 / moves.rate) as f32;
		let mut joints = [STILL; JOINTS];
		let mut twists = [0.; JOINTS];
		for (joint, q) in joints.iter_mut().enumerate() {
			let mut angles = [0.; 3];
			for ((angle, muscle), curve) in angles.iter_mut().zip(AXES[joint].muscles).zip(muscles[joint]) {
				if let (Some((_, low, high)), Some(curve)) = (muscle, curve) {
					let value = curve.at(time);
					*angle = if value < 0. { -value * low } else { value * high };
				}
			}
			if known[joint] {
				*q = turned(joint, angles);
				twists[joint] = angles[0];
			}
		}
		share_twist(&mut joints, &twists);
		let mut shot = Shot::default();
		let body = frame(&joints);
		if turns {
			let q = unit([3, 4, 5, 6].map(|i| root[i].map_or(0., |c| c.at(time))));
			joints[HIPS] = mul(mul(q, rest.turn), inverse(body.turn));
		}
		if root[..3].iter().all(Option::is_some) {
			let center = [0, 1, 2].map(|i| root[i].map_or(0., |c| c.at(time)) * size);
			shot.place = Some(sub(sub(center, turn(joints[HIPS], body.center)), BODY[HIPS].at));
		}
		for (joint, q) in joints.into_iter().enumerate() {
			if known[joint] || (joint == HIPS && turns) {
				shot.joints[joint] = Some(q);
			}
		}
		if eyes.iter().any(Option::is_some) {
			let angle = |up: bool| {
				let found: Vec<_> = EYES
					.iter()
					.zip(eyes)
					.filter_map(|(eye, curve)| (eye.1 == up).then_some(curve?.at(time) * eye.2))
					.collect();
				(found.iter().sum::<f32>() / found.len().max(1) as f32).to_radians()
			};
			let (side, up) = (angle(false), angle(true));
			shot.look = Some([side.sin() * up.cos(), up.sin(), side.cos() * up.cos()]);
		}
		shot.faces = faces.iter().map(|c| (c.at(time) / 100.).clamp(0., 1.)).collect();
		moves.shots.push(shot);
	}
	Ok(moves)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn weighted_slopes_bend_the_curve() {
		let key = |time, value, weights| Key {
			time,
			value,
			weights,
			weighted: 3,
			..Key::default()
		};
		let curve = |a, b| Curve {
			keys: vec![key(0., 0., [a, a]), key(2., 1., [b, b])],
			..Curve::default()
		};
		// 1/3 ずつなら、重みの無い曲線と同じ。
		let mut plain = curve(1. / 3., 1. / 3.);
		plain.keys.iter_mut().for_each(|k| k.weighted = 0);
		for n in 0..20 {
			let time = n as f32 / 10.;
			assert!((curve(1. / 3., 1. / 3.).at(time) - plain.at(time)).abs() < 1e-5);
		}
		// 傾き 0、重み 0.1 と 0.8。t = 0.5 で時刻 0.2375 × 2、値 0.5。
		assert!((curve(0.1, 0.8).at(0.475) - 0.5).abs() < 1e-4);
	}
}
