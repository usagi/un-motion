//! `.vrma` と `.glb`。中身は同じ glTF の動きで、`.vrma` は VRM の決まり（VRMC_vrm_animation 1.0）の印を持つ。
//!
//! 書く時は、どちらにも同じ物を書く。棒人間の骨だけで、絵は無い。
//! 読む時は、VRM の骨の割り当てが無ければ、骨の名前から体を見つける。

use std::collections::HashMap;

use anyhow::{Context, bail, ensure};
use serde_json::{Map, Value, json};

use crate::{
	moves::{BODY, HIPS, JOINTS, Moves, NEAR, RATE, arkit, canonical},
	quat::{Q, STILL, V, about, add, between, length, mirror, mirror_place, mul, turn, unit},
	rig::{Local, Node, Rig},
};

const VRMA: &str = "VRMC_vrm_animation";
const VOWELS: [&str; 5] = ["aa", "ih", "ou", "ee", "oh"];
const JAW: &str = "jawOpen";
/// 目の位置。頭の骨から。
const EYES: V = [0., 0.057, 0.021];
/// 読める長さの上限。壊れたファイルで、メモリーを使い切らないため。
const MAX_SECONDS: f32 = 6. * 3600.;
const MAX_NODES: usize = 10_000;
/// 読む数の合計の上限。同じ所を何度も指す壊れたファイルで、メモリーを使い切らないため。
const MAX_NUMBERS: usize = 100_000_000;

/// 数の列をためて、glTF の決まりの置き方で並べる。
#[derive(Default)]
struct Body {
	bytes: Vec<u8>,
	views: Vec<Value>,
	accessors: Vec<Value>,
}

impl Body {
	fn add(&mut self, kind: &str, numbers: impl IntoIterator<Item = f32>, range: Option<(f32, f32)>) -> usize {
		let start = self.bytes.len();
		self.bytes.extend(numbers.into_iter().flat_map(f32::to_le_bytes));
		let len = self.bytes.len() - start;
		let size = match kind {
			"SCALAR" => 1,
			"VEC3" => 3,
			"VEC4" => 4,
			_ => 16,
		};
		let mut accessor = json!({"bufferView": self.views.len(), "componentType": 5126, "count": len / 4 / size, "type": kind});
		if let Some((min, max)) = range {
			(accessor["min"], accessor["max"]) = (json!([min]), json!([max]));
		}
		self.views.push(json!({"buffer": 0, "byteOffset": start, "byteLength": len}));
		self.accessors.push(accessor);
		self.accessors.len() - 1
	}
}

pub(crate) fn write(moves: &Moves) -> anyhow::Result<Vec<u8>> {
	let mut body = Body::default();
	let mut nodes: Vec<Value> = BODY
		.iter()
		.enumerate()
		.map(|(n, joint)| {
			let children: Vec<_> = (0..JOINTS).filter(|c| BODY[*c].parent == Some(n)).collect();
			let mut node = json!({"name": joint.vrm, "translation": mirror_place(joint.at)});
			if !children.is_empty() {
				node["children"] = json!(children);
			}
			node
		})
		.collect();
	let mut places = [[0.; 3]; JOINTS];
	for (n, joint) in BODY.iter().enumerate() {
		places[n] = add(joint.parent.map_or([0.; 3], |p| places[p]), joint.at);
	}
	let skin = body.add(
		"MAT4",
		places.iter().flat_map(|place| {
			let [x, y, z] = mirror_place(*place).map(|c| -c);
			[1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., x, y, z, 1.]
		}),
		None,
	);
	let count = moves.shots.len();
	let times = || (0..count).map(|n| (n as f64 / moves.rate) as f32);
	let input = body.add("SCALAR", times(), Some((0., times().last().unwrap_or(0.))));
	let (mut samplers, mut channels) = (Vec::new(), Vec::new());
	let mut channel = |node: usize, path: &str, output: usize| {
		channels.push(json!({"sampler": samplers.len(), "target": {"node": node, "path": path}}));
		samplers.push(json!({"input": input, "output": output, "interpolation": "LINEAR"}));
	};
	for n in 0..JOINTS {
		// `fill` の後なので、動きがあれば、すべてのコマにある。
		let Some(turns) = moves.shots.iter().map(|s| s.joints[n]).collect::<Option<Vec<_>>>() else {
			continue;
		};
		let output = body.add("VEC4", near(turns.into_iter().map(mirror)).flatten(), None);
		channel(n, "rotation", output);
	}
	if let Some(way) = moves.shots.iter().map(|s| s.place).collect::<Option<Vec<_>>>() {
		let output = body.add("VEC3", way.into_iter().flat_map(|v| mirror_place(add(v, BODY[HIPS].at))), None);
		channel(HIPS, "translation", output);
	}
	let (mut preset, mut custom) = (Map::new(), Map::new());
	for (custom_name, name, values) in weights(moves) {
		let node = nodes.len();
		nodes.push(json!({"name": name}));
		let output = body.add("VEC3", values.into_iter().flat_map(|v| [v, 0., 0.]), None);
		channel(node, "translation", output);
		let place = if custom_name { &mut custom } else { &mut preset };
		place.insert(name, json!({"node": node}));
	}
	let bones: Map<_, _> = BODY
		.iter()
		.enumerate()
		.map(|(n, j)| (j.vrm.to_string(), json!({"node": n})))
		.collect();
	let mut vrma = json!({
		"specVersion": "1.0",
		"humanoid": {"humanBones": bones},
		"expressions": {"preset": preset, "custom": custom},
	});
	if let Some(looks) = moves.shots.iter().map(|s| s.look).collect::<Option<Vec<_>>>() {
		let node = nodes.len();
		nodes.push(json!({"name": "lookAt"}));
		let turns = looks.into_iter().map(|look| {
			let [x, y, z] = mirror_place(look);
			mul(about(1, x.atan2(z)), about(0, -y.clamp(-1., 1.).asin()))
		});
		let output = body.add("VEC4", near(turns).flatten(), None);
		channel(node, "rotation", output);
		vrma["lookAt"] = json!({"node": node, "offsetFromHeadBone": EYES});
	}
	let roots: Vec<_> = std::iter::once(HIPS).chain(JOINTS..nodes.len()).collect();
	ensure!(
		body.bytes.len() <= u32::MAX as usize / 2,
		"the motion is too long for this file type"
	);
	let doc = json!({
		"asset": {"version": "2.0", "generator": "U.N. Motion"},
		"scene": 0,
		"scenes": [{"nodes": roots}],
		"nodes": nodes,
		"skins": [{"inverseBindMatrices": skin, "skeleton": HIPS, "joints": (0..JOINTS).collect::<Vec<_>>()}],
		"animations": [{"name": "motion", "samplers": samplers, "channels": channels}],
		"accessors": body.accessors,
		"bufferViews": body.views,
		"buffers": [{"byteLength": body.bytes.len()}],
		"extensionsUsed": [VRMA],
		"extensions": {VRMA: vrma},
	});
	let mut text = serde_json::to_vec(&doc)?;
	text.resize(text.len().next_multiple_of(4), b' ');
	let total = 12 + 8 + text.len() + 8 + body.bytes.len();
	let mut out = Vec::with_capacity(total);
	out.extend(b"glTF");
	out.extend(2_u32.to_le_bytes());
	out.extend((total as u32).to_le_bytes());
	for (kind, part) in [(b"JSON", &text), (b"BIN\0", &body.bytes)] {
		out.extend((part.len() as u32).to_le_bytes());
		out.extend(kind);
		out.extend(part);
	}
	Ok(out)
}

/// 前のコマと近い符号にそろえる。間を取る時に、遠回りさせないため。
fn near(turns: impl Iterator<Item = Q>) -> impl Iterator<Item = Q> {
	let mut last = STILL;
	turns.map(move |q| {
		let dot: f32 = q.iter().zip(&last).map(|(a, b)| a * b).sum();
		last = if dot < 0. { q.map(|v| -v) } else { q };
		last
	})
}

/// 表情を、VRM の決まった名前と、そのほかに分ける。
///
/// まばたきと口の開きは、どの VRM にもある決まった名前だけに書く。両方に書くと、ARKit の表情を持つモデルで 2 重にかかる。
fn weights(moves: &Moves) -> Vec<(bool, String, Vec<f32>)> {
	let voice: Option<Vec<_>> = moves.shots.iter().map(|s| s.vowels).collect();
	let mut out = Vec::new();
	for (n, name) in moves.faces.iter().enumerate() {
		let values = moves.shots.iter().map(|s| s.faces[n]).collect();
		let (custom, name) = match name.as_str() {
			"eyeBlinkLeft" => (false, "blinkLeft"),
			"eyeBlinkRight" => (false, "blinkRight"),
			JAW if voice.is_some() => continue,
			JAW => (false, "aa"),
			name => match name.strip_prefix("vrm1:") {
				Some(name) if voice.is_some() && VOWELS.contains(&name) => continue,
				Some(name) => (!is_preset(name), name),
				None => (true, name),
			},
		};
		if !out.iter().any(|(_, before, _)| before == name) {
			out.push((custom, name.to_string(), values));
		}
	}
	for (n, name) in VOWELS.into_iter().enumerate() {
		if let Some(voice) = &voice {
			out.push((false, name.to_string(), voice.iter().map(|v| v[n]).collect()));
		}
	}
	out
}

fn is_preset(name: &str) -> bool {
	const REST: [&str; 9] = [
		"happy",
		"angry",
		"sad",
		"relaxed",
		"surprised",
		"neutral",
		"blink",
		"blinkLeft",
		"blinkRight",
	];
	REST.contains(&name) || VOWELS.contains(&name)
}

struct File {
	doc: Value,
	bin: Vec<u8>,
}

/// `value[a][b]…` の番号。
fn index(value: &Value) -> Option<usize> {
	value.as_u64().and_then(|n| usize::try_from(n).ok())
}

fn list(value: &Value) -> &[Value] {
	value.as_array().map_or(&[], Vec::as_slice)
}

fn numbers<const N: usize>(value: &Value) -> Option<[f32; N]> {
	let found: Vec<_> = list(value).iter().filter_map(|v| v.as_f64().map(|v| v as f32)).collect();
	found.try_into().ok()
}

impl File {
	fn open(bytes: &[u8]) -> anyhow::Result<Self> {
		ensure!(bytes.len() >= 12 && bytes[..4] == *b"glTF", "not a glTF binary file");
		let word = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes")));
		ensure!(word(4) == Some(2), "only glTF 2.0 can be read");
		let (mut doc, mut bin, mut at) = (None, Vec::new(), 12);
		while let (Some(len), Some(kind)) = (word(at), bytes.get(at + 4..at + 8)) {
			let part = bytes
				.get(at + 8..)
				.and_then(|b| b.get(..len as usize))
				.context("the file is cut short")?;
			match kind {
				b"JSON" => doc = Some(serde_json::from_slice(part)?),
				b"BIN\0" => bin = part.to_vec(),
				_ => {}
			}
			at += 8 + len as usize;
		}
		Ok(Self {
			doc: doc.context("the file has no content")?,
			bin,
		})
	}

	/// 数の列を、1 組ごとの個数と一緒に読む。
	fn numbers(&self, accessor: usize) -> anyhow::Result<(usize, Vec<f32>)> {
		let accessor = &self.doc["accessors"][accessor];
		ensure!(accessor["sparse"].is_null(), "sparse values cannot be read");
		let size = match accessor["type"].as_str() {
			Some("SCALAR") => 1,
			Some("VEC3") => 3,
			Some("VEC4") => 4,
			_ => bail!("unexpected kind of values"),
		};
		let (width, scale) = match accessor["componentType"].as_u64() {
			Some(5120) => (1, 127.),
			Some(5121) => (1, 255.),
			Some(5122) => (2, 32767.),
			Some(5123) => (2, 65535.),
			Some(5126) => (4, 1.),
			_ => bail!("unexpected kind of numbers"),
		};
		let count = index(&accessor["count"]).context("the number of values is missing")?;
		let view = &self.doc["bufferViews"][index(&accessor["bufferView"]).context("the values are missing")?];
		ensure!(
			self.doc["buffers"][index(&view["buffer"]).unwrap_or(0)]["uri"].is_null(),
			"values in another file cannot be read"
		);
		let stride = index(&view["byteStride"]).unwrap_or(size * width);
		ensure!(stride >= size * width, "the file is broken");
		let start = index(&view["byteOffset"])
			.unwrap_or(0)
			.checked_add(index(&accessor["byteOffset"]).unwrap_or(0))
			.context("the file is broken")?;
		let end = count
			.saturating_sub(1)
			.checked_mul(stride)
			.and_then(|n| n.checked_add(size * width)?.checked_add(start))
			.context("the file is broken")?;
		ensure!(count == 0 || end <= self.bin.len(), "the file is broken");
		let signed = matches!(accessor["componentType"].as_u64(), Some(5120 | 5122));
		let mut out = Vec::with_capacity(count * size);
		for n in 0..count {
			for i in 0..size {
				let at = start + n * stride + i * width;
				let b = &self.bin[at..at + width];
				let value = match (width, signed) {
					(1, true) => f32::from(b[0] as i8),
					(1, false) => f32::from(b[0]),
					(2, true) => f32::from(i16::from_le_bytes([b[0], b[1]])),
					(2, false) => f32::from(u16::from_le_bytes([b[0], b[1]])),
					_ => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
				};
				let value = (value / scale).max(if scale > 1. { -1. } else { f32::MIN });
				ensure!(value.is_finite(), "the file is broken");
				out.push(value);
			}
		}
		Ok((size, out))
	}
}

#[derive(Clone, Copy, PartialEq)]
enum Path {
	Place,
	Turn,
	Scale,
}

struct Track {
	node: usize,
	path: Path,
	times: Vec<f32>,
	values: Vec<f32>,
	size: usize,
	kind: Kind,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
	Step,
	Straight,
	/// 前の傾き、値、後の傾きの組。
	Curve,
}

impl Track {
	fn at(&self, time: f32, local: &mut Local) {
		let next = self.times.partition_point(|t| *t <= time);
		let a = next.saturating_sub(1);
		let b = next.min(self.times.len() - 1);
		let span = self.times[b] - self.times[a];
		let x = if b > a && span > 0. { (time - self.times[a]) / span } else { 0. };
		let per = if self.kind == Kind::Curve { 3 } else { 1 };
		let get = |n: usize, part: usize| {
			let at = (n * per + part) * self.size;
			let mut out = [0.; 4];
			out[..self.size].copy_from_slice(&self.values[at..at + self.size]);
			out
		};
		let value = match self.kind {
			Kind::Step => get(a, 0),
			Kind::Straight if self.path == Path::Turn => between(unit(get(a, 0)), unit(get(b, 0)), x),
			Kind::Straight => {
				let (p, q) = (get(a, 0), get(b, 0));
				[0, 1, 2, 3].map(|i| p[i] + (q[i] - p[i]) * x)
			}
			Kind::Curve => {
				let (p, m, q, n) = (get(a, 1), get(a, 2), get(b, 1), get(b, 0));
				let (x2, x3) = (x * x, x * x * x);
				[0, 1, 2, 3].map(|i| {
					(2. * x3 - 3. * x2 + 1.) * p[i]
						+ (x3 - 2. * x2 + x) * span * m[i]
						+ (3. * x2 - 2. * x3) * q[i]
						+ (x3 - x2) * span * n[i]
				})
			}
		};
		let place = [value[0], value[1], value[2]];
		match self.path {
			Path::Place => local.place = place,
			Path::Turn => local.turn = unit(value),
			Path::Scale => local.scale = place,
		}
	}
}

/// 骨の並びを、親が必ず前に来るようにする。返すのは、ファイルでの番号。
fn order(nodes: &[Value]) -> anyhow::Result<(Vec<usize>, Vec<Option<usize>>)> {
	let mut parents = vec![None; nodes.len()];
	for (n, node) in nodes.iter().enumerate() {
		for child in list(&node["children"]).iter().filter_map(index) {
			let slot = parents.get_mut(child).context("the file is broken")?;
			ensure!(slot.is_none(), "the file is broken");
			*slot = Some(n);
		}
	}
	let mut out: Vec<usize> = (0..nodes.len()).filter(|n| parents[*n].is_none()).collect();
	let mut at = 0;
	// 親が 1 つずつなので、輪になっていれば、根からは届かない。
	while at < out.len() {
		out.extend(list(&nodes[out[at]]["children"]).iter().filter_map(index));
		at += 1;
	}
	ensure!(out.len() == nodes.len(), "the file is broken");
	Ok((out, parents))
}

fn rest(node: &Value) -> Local {
	if let Some(m) = numbers::<16>(&node["matrix"]) {
		let axis = |n: usize| [m[n * 4], m[n * 4 + 1], m[n * 4 + 2]];
		let axes = [axis(0), axis(1), axis(2)];
		let size = axes.map(length);
		let [x, y, z] = [0, 1, 2].map(|i| axes[i].map(|c| c / size[i].max(1e-9)));
		return Local {
			place: axis(3),
			turn: crate::quat::from_axes(x, y, z),
			scale: size,
		};
	}
	Local {
		place: numbers(&node["translation"]).unwrap_or_default(),
		turn: numbers(&node["rotation"]).map_or(STILL, unit),
		scale: numbers(&node["scale"]).unwrap_or([1.; 3]),
	}
}

pub(crate) fn read(bytes: &[u8]) -> anyhow::Result<Moves> {
	let file = File::open(bytes)?;
	let nodes = list(&file.doc["nodes"]);
	let (order, parents) = order(nodes)?;
	let mut place = vec![0; nodes.len()];
	for (n, old) in order.iter().enumerate() {
		place[*old] = n;
	}
	let tracks = tracks(&file, &place)?;
	let vrma = &file.doc["extensions"][VRMA];
	let bones = [vrma, &file.doc["extensions"]["VRMC_vrm"]]
		.into_iter()
		.map(|e| &e["humanoid"]["humanBones"])
		.find(|b| b.is_object());
	let known = bones.map(|bones| std::array::from_fn(|n| index(&bones[BODY[n].vrm]["node"]).and_then(|node| place.get(node)).copied()));
	let mut locals: Vec<_> = order.iter().map(|n| rest(&nodes[*n])).collect();
	let rig = Rig::new(
		order
			.iter()
			.zip(&locals)
			.map(|(n, rest)| Node {
				name: nodes[*n]["name"].as_str().unwrap_or_default().to_string(),
				parent: parents[*n].map(|p| place[p]),
				rest: *rest,
			})
			.collect(),
		known,
	);
	let faces = faces(vrma, &place);
	let look = index(&vrma["lookAt"]["node"]).and_then(|n| place.get(n)).copied();
	// 顔だけ、目だけの動きもある。
	let mut rig = match rig {
		Ok(rig) => Some(rig),
		Err(_) if known.is_none() && (!faces.is_empty() || look.is_some()) => None,
		Err(err) => return Err(err),
	};
	let end = tracks.iter().filter_map(|t| t.times.last()).copied().fold(0., f32::max);
	ensure!(nodes.len() <= MAX_NODES, "the file has too many bones");
	ensure!(
		!tracks.is_empty() && (0. ..=MAX_SECONDS).contains(&end),
		"the file has no motion, or it is too long"
	);
	let mut moves = Moves {
		rate: f64::from(RATE),
		..Moves::default()
	};
	let set = Faces::new(&faces, &mut moves.faces);
	let moved: Vec<bool> = (0..nodes.len()).map(|n| tracks.iter().any(|t| t.node == n)).collect();
	for n in 0..=(f64::from(end) * moves.rate + NEAR).floor() as usize {
		let time = (n as f64 / moves.rate) as f32;
		for track in &tracks {
			track.at(time, &mut locals[track.node]);
		}
		let mut shot = rig.as_mut().map(|rig| rig.shot(&locals)).unwrap_or_default();
		shot.look = look.filter(|n| moved[*n]).map(|n| mirror_place(turn(locals[n].turn, [0., 0., 1.])));
		set.put(&locals, &mut shot);
		moves.shots.push(shot);
	}
	Ok(moves)
}

fn tracks(file: &File, place: &[usize]) -> anyhow::Result<Vec<Track>> {
	let animation = list(&file.doc["animations"]).first().context("the file has no motion")?;
	let mut inputs: HashMap<usize, Vec<f32>> = HashMap::new();
	let (mut out, mut total) = (Vec::new(), 0);
	for channel in list(&animation["channels"]) {
		let target = &channel["target"];
		let (path, want) = match target["path"].as_str() {
			Some("translation") => (Path::Place, 3),
			Some("rotation") => (Path::Turn, 4),
			Some("scale") => (Path::Scale, 3),
			_ => continue,
		};
		let Some(node) = index(&target["node"]) else { continue };
		let sampler = &animation["samplers"][index(&channel["sampler"]).context("the file is broken")?];
		let input = index(&sampler["input"]).context("the file is broken")?;
		let times = match inputs.get(&input) {
			Some(times) => times.clone(),
			None => {
				let (size, times) = file.numbers(input)?;
				ensure!(size == 1 && times.is_sorted(), "the file is broken");
				inputs.entry(input).or_insert(times).clone()
			}
		};
		let (size, values) = file.numbers(index(&sampler["output"]).context("the file is broken")?)?;
		let kind = match sampler["interpolation"].as_str() {
			Some("STEP") => Kind::Step,
			Some("CUBICSPLINE") => Kind::Curve,
			_ => Kind::Straight,
		};
		let per = if kind == Kind::Curve { 3 } else { 1 };
		ensure!(size == want && values.len() == times.len() * size * per, "the file is broken");
		total += times.len() + values.len();
		ensure!(total <= MAX_NUMBERS, "the motion is too long");
		if times.is_empty() {
			continue;
		}
		out.push(Track {
			node: *place.get(node).context("the file is broken")?,
			path,
			times,
			values,
			size,
			kind,
		});
	}
	ensure!(!out.is_empty(), "the file has no motion");
	Ok(out)
}

/// 表情の名前と、値を持つ骨。
fn faces(vrma: &Value, place: &[usize]) -> Vec<(String, usize)> {
	["preset", "custom"]
		.into_iter()
		.filter_map(|kind| vrma["expressions"][kind].as_object())
		.flatten()
		.filter_map(|(name, at)| Some((name.clone(), *place.get(index(&at["node"])?)?)))
		.collect()
}

/// VRM の表情を、ARKit の名前と声の口へ直す。
struct Faces {
	/// 骨と、入れる先。
	direct: Vec<(usize, usize)>,
	/// 両目を閉じる物。
	blink: Option<(usize, [usize; 2])>,
	vowels: [Option<usize>; 5],
	/// 「あ」のほかにも口の形があれば、声の口として流す。
	voice: bool,
	jaw: Option<usize>,
}

impl Faces {
	fn new(found: &[(String, usize)], names: &mut Vec<String>) -> Self {
		let find = |name: &str| found.iter().find(|(n, _)| n == name).map(|(_, node)| *node);
		let mut add = |name: String| {
			names.iter().position(|n| *n == name).unwrap_or_else(|| {
				names.push(name);
				names.len() - 1
			})
		};
		let vowels = VOWELS.map(find);
		// ARKit の名前の物を先に決め、VRM の決まった名前は、無い時だけ使う。
		let mut direct: Vec<_> = found
			.iter()
			.filter(|(name, _)| arkit(name).is_some())
			.map(|(name, node)| (*node, add(canonical(name))))
			.collect();
		let has = |name: &str| found.iter().any(|(n, _)| arkit(n) == Some(name));
		for (name, node) in found.iter().filter(|(name, _)| arkit(name).is_none()) {
			let name = match name.as_str() {
				"blinkLeft" if has("eyeBlinkLeft") => continue,
				"blinkRight" if has("eyeBlinkRight") => continue,
				"blinkLeft" => "eyeBlinkLeft".into(),
				"blinkRight" => "eyeBlinkRight".into(),
				"blink" => continue,
				name if VOWELS.contains(&name) => continue,
				name => format!("vrm1:{name}"),
			};
			direct.push((*node, add(name)));
		}
		let blink = find("blink")
			.filter(|_| !has("eyeBlinkLeft") && !has("eyeBlinkRight"))
			.map(|node| (node, ["eyeBlinkLeft", "eyeBlinkRight"].map(|n| add(n.into()))));
		let jaw = (vowels.iter().any(Option::is_some) && !has(JAW)).then(|| add(JAW.into()));
		Self {
			direct,
			blink,
			vowels,
			voice: vowels[1..].iter().any(Option::is_some),
			jaw,
		}
	}

	fn put(&self, locals: &[Local], shot: &mut crate::moves::Shot) {
		let value = |node: usize| locals[node].place[0].clamp(0., 1.);
		let most = self
			.direct
			.iter()
			.map(|d| d.1)
			.chain(self.blink.iter().flat_map(|b| b.1))
			.chain(self.jaw)
			.max();
		shot.faces.resize(most.map_or(0, |n| n + 1), 0.);
		for (node, at) in &self.direct {
			shot.faces[*at] = value(*node);
		}
		if let Some((node, both)) = self.blink {
			for at in both {
				shot.faces[at] = shot.faces[at].max(value(node));
			}
		}
		let vowels = self.vowels.map(|node| node.map_or(0., value));
		if self.voice {
			shot.vowels = Some(vowels);
		}
		if let Some(jaw) = self.jaw {
			let [a, i, u, e, o] = vowels;
			shot.faces[jaw] = (a + 0.2 * i + 0.2 * u + 0.4 * e + 0.5 * o).min(1.);
		}
	}
}
