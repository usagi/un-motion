//! `.bvh`。骨の動きだけで、表情と目は無い。
//!
//! 書く向きは、+Y が上、+Z が正面の右手系。単位はセンチメートル。

use std::fmt::Write;

use anyhow::{Context, bail, ensure};

use crate::{
	moves::{BODY, HIPS, JOINTS, Moves, RATE},
	quat::{Q, STILL, about, add, between, mirror, mirror_place, mul},
	rig::{Local, Node, Rig},
};

const CM: f32 = 100.;
const MAX_NODES: usize = 10_000;
const MAX_FRAMES: usize = 6 * 3600 * 240;

pub(crate) fn write(moves: &Moves) -> anyhow::Result<Vec<u8>> {
	let mut out = String::from("HIERARCHY\n");
	let mut order = Vec::new();
	joint(&mut out, HIPS, 0, &mut order)?;
	writeln!(out, "MOTION\nFrames: {}\nFrame Time: {:.7}", moves.shots.len(), 1. / moves.rate)?;
	let mut last = [[0.; 3]; JOINTS];
	for shot in &moves.shots {
		let [x, y, z] = mirror_place(add(shot.place.unwrap_or_default(), BODY[HIPS].at)).map(|c| c * CM);
		write!(out, "{x:.4} {y:.4} {z:.4}")?;
		for n in &order {
			let angles = to_angles(mirror(shot.joints[*n].unwrap_or(STILL)), last[*n]);
			last[*n] = angles;
			let [z, x, y] = angles.map(f32::to_degrees);
			write!(out, " {z:.4} {x:.4} {y:.4}")?;
		}
		out.push('\n');
	}
	Ok(out.into_bytes())
}

fn joint(out: &mut String, n: usize, depth: usize, order: &mut Vec<usize>) -> anyhow::Result<()> {
	order.push(n);
	let pad = "\t".repeat(depth);
	// 根の位置に OFFSET を足すアプリと足さないアプリがあるので、0 にして、動きの方に高さを入れる。
	let [x, y, z] = if n == HIPS {
		[0.; 3]
	} else {
		mirror_place(BODY[n].at).map(|c| c * CM)
	};
	let (kind, channels) = if n == HIPS {
		("ROOT", "6 Xposition Yposition Zposition")
	} else {
		("JOINT", "3")
	};
	writeln!(out, "{pad}{kind} {}\n{pad}{{\n{pad}\tOFFSET {x:.4} {y:.4} {z:.4}", BODY[n].vrm)?;
	writeln!(out, "{pad}\tCHANNELS {channels} Zrotation Xrotation Yrotation")?;
	let mut last = true;
	for child in (0..JOINTS).filter(|c| BODY[*c].parent == Some(n)) {
		joint(out, child, depth + 1, order)?;
		last = false;
	}
	if last {
		// 先の長さは、手前の骨と同じ向きにする。頭は上、つま先は前へ。
		let [x, y, z] = match BODY[n].vrm {
			"head" => [0., 15., 0.],
			"leftToes" | "rightToes" => [0., 0., 5.],
			_ => mirror_place(BODY[n].at).map(|c| c * CM * 0.8),
		};
		writeln!(out, "{pad}\tEnd Site\n{pad}\t{{\n{pad}\t\tOFFSET {x:.4} {y:.4} {z:.4}\n{pad}\t}}")?;
	}
	writeln!(out, "{pad}}}")?;
	Ok(())
}

/// Z、X、Y の順に回す角度。前のコマから、なるべく飛ばないようにする。
fn to_angles([x, y, z, w]: Q, last: [f32; 3]) -> [f32; 3] {
	let sin = 2. * (y * z + w * x);
	let angles = if sin.abs() > 0.99999 {
		// Y と Z が同じ軸になる。Y は前のままにして、Z で合わせる。
		let sum = (2. * (x * y + w * z)).atan2(1. - 2. * (y * y + z * z));
		[sum - last[2] * sin.signum(), sin.signum() * std::f32::consts::FRAC_PI_2, last[2]]
	} else {
		[
			(2. * (w * z - x * y)).atan2(1. - 2. * (x * x + z * z)),
			sin.asin(),
			(2. * (w * y - x * z)).atan2(1. - 2. * (x * x + y * y)),
		]
	};
	let turn = std::f32::consts::TAU;
	let close = |a: [f32; 3]| [0, 1, 2].map(|i| a[i] + ((last[i] - a[i]) / turn).round() * turn);
	let far = |a: [f32; 3]| [0, 1, 2].map(|i| (a[i] - last[i]).abs()).iter().sum::<f32>();
	let half = turn / 2.;
	// 同じ向きを表す、もう 1 組の角度。
	let (a, b) = (close(angles), close([angles[0] + half, half - angles[1], angles[2] + half]));
	if far(b) < far(a) { b } else { a }
}

/// どの軸を、動かすか回すか。
#[derive(Clone, Copy)]
enum Channel {
	Place(usize),
	Turn(usize),
}

pub(crate) fn read(bytes: &[u8]) -> anyhow::Result<Moves> {
	let text = String::from_utf8_lossy(bytes);
	let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
	ensure!(lines.next().is_some_and(|l| l.eq_ignore_ascii_case("HIERARCHY")), "not a BVH file");
	let mut nodes: Vec<Node> = Vec::new();
	let mut channels: Vec<(usize, Channel)> = Vec::new();
	let mut open: Vec<usize> = Vec::new();
	loop {
		let line = lines.next().context("the file is cut short")?;
		let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
		let rest = rest.trim();
		match word.to_ascii_uppercase().as_str() {
			"ROOT" | "JOINT" | "END" => {
				// 2 人目からは読まない骨として置く。
				nodes.push(Node {
					name: if word.eq_ignore_ascii_case("END") {
						String::new()
					} else {
						rest.trim_end_matches('{').trim().to_string()
					},
					parent: open.last().copied(),
					rest: Local::STILL,
				});
				open.push(nodes.len() - 1);
			}
			"{" => {}
			"}" => {
				open.pop().context("the file is broken")?;
			}
			"OFFSET" => {
				let place: Vec<f32> = rest.split_whitespace().map(str::parse).collect::<Result<_, _>>()?;
				let at = *open.last().context("the file is broken")?;
				nodes[at].rest.place = place.try_into().ok().context("the file is broken")?;
			}
			"CHANNELS" => {
				let at = *open.last().context("the file is broken")?;
				for name in rest.split_whitespace().skip(1) {
					let axis = match name.as_bytes()[0].to_ascii_uppercase() {
						b'X' => 0,
						b'Y' => 1,
						b'Z' => 2,
						_ => bail!("unknown channel {name}"),
					};
					let turns = name.to_ascii_lowercase().ends_with("rotation");
					channels.push((at, if turns { Channel::Turn(axis) } else { Channel::Place(axis) }));
				}
			}
			"MOTION" => break,
			_ => bail!("unexpected line: {line}"),
		}
	}
	ensure!(open.is_empty() && !channels.is_empty(), "the file is broken");
	let mut head = |name: &str| {
		let line = lines.next().filter(|l| l.to_ascii_lowercase().starts_with(name))?;
		line.rsplit([':', ' ', '\t']).find(|w| !w.is_empty()).map(str::to_string)
	};
	let count: usize = head("frames").context("the number of frames is missing")?.parse()?;
	let step: f64 = head("frame time").context("the frame time is missing")?.parse()?;
	ensure!(
		(1e-4..=10.).contains(&step) && (1..=MAX_FRAMES).contains(&count),
		"the file has no motion, or it is too long"
	);
	ensure!(nodes.len() <= MAX_NODES, "the file has too many bones");
	let still: Vec<Local> = nodes.iter().map(|n| n.rest).collect();
	let mut rig = Rig::new(nodes, None)?;
	let rate = (1. / step).min(f64::from(RATE));
	let mut moves = Moves { rate, ..Moves::default() };
	let mut last: Option<Vec<Local>> = None;
	let mut words = lines.flat_map(str::split_whitespace);
	'frames: for frame in 0..count {
		let mut pose = still.clone();
		for (node, channel) in &channels {
			// 途中で切れていても、そこまでは使う。
			let Some(word) = words.next() else { break 'frames };
			let value: f32 = word.parse()?;
			ensure!(value.is_finite(), "the file is broken");
			let local = &mut pose[*node];
			match channel {
				Channel::Place(axis) => local.place[*axis] = value,
				Channel::Turn(axis) => local.turn = mul(local.turn, about(*axis, value.to_radians())),
			}
		}
		// 読みながら、流す速さに合わせて取る。全部をためると、大きなファイルでメモリーが足りなくなる。
		let before = last.as_ref().unwrap_or(&pose);
		loop {
			let at = moves.shots.len() as f64 / rate / step;
			if at > frame as f64 + 1e-6 {
				break;
			}
			let x = (at - (frame as f64 - 1.)).clamp(0., 1.) as f32;
			let between: Vec<_> = before
				.iter()
				.zip(&pose)
				.map(|(a, b)| Local {
					place: [0, 1, 2].map(|i| a.place[i] + (b.place[i] - a.place[i]) * x),
					turn: between(a.turn, b.turn, x),
					..*a
				})
				.collect();
			moves.shots.push(rig.shot(&between));
		}
		last = Some(pose);
	}
	ensure!(!moves.shots.is_empty(), "the file has no motion");
	Ok(moves)
}
