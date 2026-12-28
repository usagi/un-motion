//! ほかのアプリが作った骨組みを、`moves` の決まりへ直す。
//!
//! 骨の名前、向き、立っている時の姿勢、大きさは、ファイルごとに違う。名前と親子から体の骨を見つけ、
//! 腕や脚を伸ばした姿勢を基準に取り直す。

use anyhow::ensure;

use crate::{
	moves::{
		BODY, CHEST, FINGERS, FOOT, HAND, HEAD, HIPS, JOINTS, LEG, LOWER_ARM, LOWER_LEG, NECK, RIGHT, RIGHT_FINGERS, SHOULDER, SPINE, Shot,
		TOES, UPPER_ARM, UPPER_CHEST, UPPER_LEG,
	},
	quat::{Q, STILL, V, add, cross, dot, from_axes, inverse, length, mirror, mirror_place, mul, sub, swing, turn, unit},
};

/// 親からの位置と回転。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Local {
	pub place: V,
	pub turn: Q,
	pub scale: V,
}

impl Local {
	pub const STILL: Self = Self {
		place: [0.; 3],
		turn: STILL,
		scale: [1.; 3],
	};
}

pub(crate) struct Node {
	pub name: String,
	/// 必ず自分より前にある。
	pub parent: Option<usize>,
	pub rest: Local,
}

pub(crate) struct Rig {
	nodes: Vec<Node>,
	map: [Option<usize>; JOINTS],
	/// 立っている時の向きを打ち消し、伸ばした姿勢を基準にする回転。
	base: [Q; JOINTS],
	/// ファイルの向きから、+Y が上、+Z が正面、+X が左の右手系へ。
	basis: Q,
	/// 腰の位置の基準。横と奥は、最初のコマに合わせる時は無い。
	origin: (Option<V>, f32),
	size: f32,
}

/// 置いた場所と向き。
type World = Vec<(V, Q, V)>;

fn world(nodes: &[Node], locals: &[Local]) -> World {
	let mut out = World::with_capacity(nodes.len());
	for (node, local) in nodes.iter().zip(locals) {
		let (place, q, scale) = node.parent.map_or(([0.; 3], STILL, [1.; 3]), |p| out[p]);
		let at = [0, 1, 2].map(|i| local.place[i] * scale[i]);
		out.push((
			add(place, turn(q, at)),
			unit(mul(q, local.turn)),
			[0, 1, 2].map(|i| scale[i] * local.scale[i]),
		));
	}
	out
}

impl Rig {
	/// `known` は、ファイルに書かれた骨の割り当て。その時は、基準の姿勢も VRM の決まりの通りとみなす。
	pub fn new(nodes: Vec<Node>, known: Option<[Option<usize>; JOINTS]>) -> anyhow::Result<Self> {
		let rest = world(&nodes, &nodes.iter().map(|n| n.rest).collect::<Vec<_>>());
		let map = known.unwrap_or_else(|| find_bones(&nodes));
		ensure!(
			map[HIPS].is_some() && [SPINE, CHEST, HEAD, UPPER_ARM, UPPER_LEG].iter().any(|n| map[*n].is_some()),
			"no human skeleton was found"
		);
		let at = |joint: usize| map[joint].map(|n| rest[n].0);
		let basis = if known.is_some() { STILL } else { facing(&at) };
		let canon = |v: V| mirror_place(turn(basis, v));
		let mut base = [STILL; JOINTS];
		for (joint, base) in base.iter_mut().enumerate() {
			let Some(n) = map[joint] else { continue };
			let straight = if known.is_some() {
				STILL
			} else {
				straighten(&nodes, &rest, &map, joint, &canon)
			};
			// 正面を向けた後の回転に、伸ばす回転を重ねる。
			*base = inverse(mul(straight, mul(basis, rest[n].1)));
		}
		let hips = at(HIPS).map(canon).expect("checked above");
		let foot = [FOOT, FOOT + RIGHT, LOWER_LEG, LOWER_LEG + RIGHT]
			.into_iter()
			.find_map(|n| at(n).map(canon));
		let leg = foot.map_or(hips[1].abs(), |foot| hips[1] - foot[1]);
		let low = rest.iter().map(|w| canon(w.0)[1]).fold(f32::MAX, f32::min);
		let origin = if known.is_some() || hips[1].abs() > leg * 0.5 {
			(known.map(|_| hips), hips[1])
		} else {
			(None, hips[1] - low)
		};
		// 脚が無い時は、大きさが分からない。メートルとみなす。
		let size = if leg > 1e-4 { LEG / leg } else { 1. };
		Ok(Self {
			nodes,
			map,
			base,
			basis,
			origin,
			size,
		})
	}

	/// `locals` は、骨組みと同じ並びの、ある時の姿勢。
	pub fn shot(&mut self, locals: &[Local]) -> Shot {
		let now = world(&self.nodes, locals);
		let mut turned: [Option<Q>; JOINTS] = [None; JOINTS];
		for joint in 0..JOINTS {
			turned[joint] = self.map[joint].map(|n| mirror(mul(mul(self.basis, now[n].1), self.base[joint])));
		}
		let mut shot = Shot::default();
		for joint in 0..JOINTS {
			let Some(q) = turned[joint] else { continue };
			let mut parent = BODY[joint].parent;
			while let Some(p) = parent.filter(|p| turned[*p].is_none()) {
				parent = BODY[p].parent;
			}
			shot.joints[joint] = Some(unit(parent.map_or(q, |p| mul(inverse(turned[p].expect("found above")), q))));
		}
		if let Some(n) = self.map[HIPS] {
			let hips = mirror_place(turn(self.basis, now[n].0));
			let from = *self.origin.0.get_or_insert(hips);
			shot.place = Some([hips[0] - from[0], hips[1] - self.origin.1, hips[2] - from[2]].map(|v| v * self.size));
		}
		shot
	}
}

/// 上、左、正面を、立っている姿勢から決める。
fn facing(at: &impl Fn(usize) -> Option<V>) -> Q {
	let pair = |joint: usize| Some(sub(at(joint)?, at(joint + RIGHT)?)).filter(|v| length(*v) > 1e-5);
	let left = pair(UPPER_LEG).or_else(|| pair(UPPER_ARM)).or_else(|| pair(SHOULDER));
	let hips = at(HIPS).unwrap_or_default();
	let up = [HEAD, NECK, UPPER_CHEST, CHEST, SPINE]
		.into_iter()
		.find_map(|n| at(n).map(|v| sub(v, hips)).filter(|v| length(*v) > 1e-5));
	let (Some(left), Some(up)) = (left, up) else { return STILL };
	// 前かがみなどの癖まで打ち消さないように、ファイルの軸に合わせる。
	let up = nearest_axis(up);
	let left = nearest_axis(sub(left, up.map(|c| c * dot(left, up))));
	let front = cross(left, up);
	if length(front) < 0.5 {
		return STILL;
	}
	inverse(from_axes(left, up, front))
}

fn nearest_axis(v: V) -> V {
	let most = (0..3).max_by(|a, b| v[*a].abs().total_cmp(&v[*b].abs())).expect("three axes");
	let mut axis = [0.; 3];
	axis[most] = v[most].signum();
	axis
}

/// 腕は真横、脚は真下へ伸ばす回転。向きは、右手系で返す。
fn straighten(nodes: &[Node], rest: &World, map: &[Option<usize>; JOINTS], joint: usize, canon: &impl Fn(V) -> V) -> Q {
	let toward = |from: usize, to: Option<usize>, goal: V| {
		let (a, b) = (map[from]?, to?);
		let now = sub(canon(rest[b].0), canon(rest[a].0));
		(length(now) > 1e-6).then(|| mirror(swing(now, goal)))
	};
	let side = if joint < FINGERS {
		usize::from((SHOULDER + RIGHT..SHOULDER + RIGHT * 2).contains(&joint))
	} else {
		usize::from(joint >= FINGERS + RIGHT_FINGERS)
	};
	let out = [if side == 0 { -1. } else { 1. }, 0., 0.];
	let arm = side * RIGHT;
	let finger = |digit: usize, n: usize| FINGERS + side * RIGHT_FINGERS + digit * 3 + n;
	let lower_arm = || toward(LOWER_ARM + arm, map[HAND + arm], out);
	let hand = || {
		[2, 1, 3, 4]
			.into_iter()
			.find_map(|digit| toward(HAND + arm, map[finger(digit, 0)], out))
			.or_else(lower_arm)
	};
	match joint {
		n if n == UPPER_ARM + arm => toward(n, map[LOWER_ARM + arm].or(map[HAND + arm]), out),
		n if n == LOWER_ARM + arm => lower_arm(),
		n if n == HAND + arm => hand(),
		UPPER_LEG | 18 => toward(joint, map[joint + 1].or(map[joint + 2]), [0., -1., 0.]),
		LOWER_LEG | 19 => toward(joint, map[joint + 1], [0., -1., 0.]),
		n if n >= FINGERS + side * RIGHT_FINGERS + 3 => {
			let first = n - (n - FINGERS) % 3;
			// 先の骨は、その先に続く物があれば、そちらへ向ける。
			let next = |n: usize| {
				if (n - FINGERS) % 3 < 2 {
					map[n + 1]
				} else {
					map[n].and_then(|at| (at + 1..nodes.len()).find(|c| nodes[*c].parent == Some(at)))
				}
			};
			(first..=n).rev().find_map(|n| toward(n, next(n), out)).or_else(hand)
		}
		n if n >= FINGERS => hand(),
		_ => None,
	}
	.unwrap_or(STILL)
}

/// 名前を、小文字の語と、左右に分ける。
struct Name {
	/// 語をつないだ物。左右を表す語は含まない。
	plain: String,
	/// 左なら 0、右なら 1。
	side: Option<usize>,
}

impl Name {
	fn new(name: &str) -> Self {
		let name = name.rsplit([':', '|']).next().unwrap_or(name);
		let mut words: Vec<String> = Vec::new();
		let mut before = ' ';
		for c in name.chars() {
			let kind = |c: char| (c.is_alphabetic(), c.is_numeric());
			if !c.is_alphanumeric() {
				before = ' ';
				continue;
			}
			let new = before == ' ' || kind(before) != kind(c) || (c.is_uppercase() && !before.is_uppercase());
			if new {
				words.push(String::new());
			}
			words.last_mut().expect("just added").extend(c.to_lowercase());
			before = c;
		}
		let mut side = None;
		words.retain(|word| {
			let found = match word.as_str() {
				"l" | "left" => 0,
				"r" | "right" => 1,
				_ => return true,
			};
			side = side.or(Some(found));
			false
		});
		let mut plain = words.concat();
		if side.is_none() {
			// 「leftarm」「LThumb」「lcollar」のように、くっついた名前。
			for (n, long) in ["left", "right"].into_iter().enumerate() {
				let short = &long[..1];
				if let Some(rest) = plain.strip_prefix(long).or_else(|| plain.strip_suffix(long)) {
					(side, plain) = (Some(n), rest.to_string());
					break;
				}
				if let Some(rest) = plain
					.strip_prefix(short)
					.filter(|rest| part(rest).is_some() || DIGITS.concat().iter().any(|d| rest.starts_with(d)))
				{
					(side, plain) = (Some(n), rest.to_string());
					break;
				}
			}
		}
		for prefix in ["jbipc", "jbip", "bip01", "bip001", "bip", "def", "org"] {
			if let Some(rest) = plain.strip_prefix(prefix).filter(|rest| !rest.is_empty()) {
				plain = rest.to_string();
			}
		}
		Self { plain, side }
	}
}

const DIGITS: [&[&str]; 5] = [&["thumb"], &["index"], &["middle", "mid"], &["ring"], &["little", "pinky"]];

#[derive(Clone, Copy, PartialEq)]
enum Part {
	Shoulder,
	/// 上腕の名前がほかに無ければ上腕、あれば肩。
	ShoulderOrArm,
	UpperArm,
	LowerArm,
	Hand,
	UpperLeg,
	LowerLeg,
	Foot,
	Toes,
}

fn part(name: &str) -> Option<Part> {
	Some(match name {
		"collar" | "clavicle" | "shoulderblade" => Part::Shoulder,
		"shoulder" => Part::ShoulderOrArm,
		"upperarm" | "uparm" | "arm" | "armupper" | "shldr" => Part::UpperArm,
		"lowerarm" | "forearm" | "lowarm" | "elbow" | "armlower" => Part::LowerArm,
		"hand" | "wrist" => Part::Hand,
		"upperleg" | "upleg" | "thigh" | "hip" | "legupper" => Part::UpperLeg,
		"lowerleg" | "leg" | "lowleg" | "calf" | "shin" | "knee" | "leglower" => Part::LowerLeg,
		"foot" | "ankle" => Part::Foot,
		"toe" | "toes" | "toebase" | "toe0" | "ball" => Part::Toes,
		_ => return None,
	})
}

fn find_bones(nodes: &[Node]) -> [Option<usize>; JOINTS] {
	let names: Vec<Name> = nodes.iter().map(|n| Name::new(&n.name)).collect();
	let mut map = [None; JOINTS];
	// VRM の名前でそろっていれば、それを使う。UNM が書いた物も、ここで決まる。
	let exact = |joint: usize| nodes.iter().position(|n| n.name.eq_ignore_ascii_case(BODY[joint].vrm));
	// 名前の違う骨が混ざっていれば、残りだけを下で探す。
	if [HIPS, SPINE, HEAD, UPPER_ARM, UPPER_LEG].into_iter().all(|n| exact(n).is_some()) {
		map = std::array::from_fn(exact);
	}
	let used: Vec<usize> = map.iter().flatten().copied().collect();
	for side in 0..2 {
		let find = |part_of: Part| {
			(0..nodes.len()).find(|n| !used.contains(n) && names[*n].side == Some(side) && part(&names[*n].plain) == Some(part_of))
		};
		let is_arm = find(Part::Shoulder).is_some() || find(Part::UpperArm).is_none();
		let shared = find(Part::ShoulderOrArm);
		let set = |slot: &mut Option<usize>, found: Option<usize>| *slot = slot.or(found);
		let step = side * RIGHT;
		set(&mut map[SHOULDER + step], find(Part::Shoulder).or(shared.filter(|_| !is_arm)));
		set(&mut map[UPPER_ARM + step], find(Part::UpperArm).or(shared.filter(|_| is_arm)));
		set(&mut map[LOWER_ARM + step], find(Part::LowerArm));
		set(&mut map[HAND + step], find(Part::Hand));
		set(&mut map[UPPER_LEG + step], find(Part::UpperLeg));
		set(&mut map[LOWER_LEG + step], find(Part::LowerLeg));
		set(&mut map[FOOT + step], find(Part::Foot));
		set(&mut map[TOES + step], find(Part::Toes));
		for (digit, words) in DIGITS.into_iter().enumerate() {
			let mut found = (0..nodes.len()).filter(|n| {
				let name = &names[*n];
				let hit = name.side == Some(side) && words.iter().any(|w| name.plain.contains(w)) && !name.plain.contains("toe");
				hit && (digit == 0 || !(name.plain.contains("metacarpal") || name.plain.ends_with('0')))
			});
			let from = FINGERS + side * RIGHT_FINGERS + digit * 3;
			if map[from..from + 3].iter().any(Option::is_some) {
				continue;
			}
			for n in 0..3 {
				set(&mut map[FINGERS + side * RIGHT_FINGERS + digit * 3 + n], found.next());
			}
		}
	}
	torso(nodes, &names, &mut map);
	map
}

/// 胴は名前の付け方がまちまちなので、脚の付け根から頭までの並びで決める。
fn torso(nodes: &[Node], names: &[Name], map: &mut [Option<usize>; JOINTS]) {
	let line = |n: usize| std::iter::successors(Some(n), |n| nodes[*n].parent).collect::<Vec<_>>();
	let meet = |a: Option<usize>, b: Option<usize>| {
		let below = line(b?);
		line(a?).into_iter().find(|n| below.contains(n))
	};
	let named = |words: &[&str]| (0..nodes.len()).find(|n| names[*n].side.is_none() && words.contains(&names[*n].plain.as_str()));
	map[HIPS] = map[HIPS]
		.or_else(|| named(&["hips", "pelvis", "hip"]))
		.or_else(|| meet(map[UPPER_LEG], map[UPPER_LEG + RIGHT]));
	map[HEAD] = map[HEAD].or_else(|| named(&["head"]));
	let Some(hips) = map[HIPS] else { return };
	let top = meet(map[UPPER_ARM], map[UPPER_ARM + RIGHT]).or(map[NECK]).or(map[HEAD]);
	if let Some(head) = map[HEAD] {
		map[NECK] = map[NECK].or_else(|| {
			let above = line(head);
			let below = above.iter().position(|n| Some(*n) == top).unwrap_or(1);
			// 首が 2 つに分かれている時は、付け根の方。
			(below > 1).then(|| above[below - 1])
		});
	}
	if map[SPINE].is_some() {
		return;
	}
	let Some(top) = top else { return };
	let mut spine: Vec<_> = line(top).into_iter().take_while(|n| *n != hips).collect();
	spine.reverse();
	spine.retain(|n| Some(*n) != map[NECK] && Some(*n) != map[HEAD]);
	(map[SPINE], map[CHEST], map[UPPER_CHEST]) = match spine[..] {
		[] => (None, None, None),
		[a] => (Some(a), None, None),
		[a, b] => (Some(a), Some(b), None),
		[a, b, .., c] => (Some(a), Some(b), Some(c)),
	};
}
