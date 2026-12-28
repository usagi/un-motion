//! 「星座」の描画。とらえた動きを、うさぎ座として見せる。

use super::{HEADER_H, Painter};
use crate::i18n::Msg;
use crate::sky::{Calibration, Condition, FACE_STEPS, Face, Head, Health, Person, Point};
use crate::state::{Action, Tab};
use std::time::Instant;
use unuit::{Bounds, area};
use unuit_ui::software::{TextStyle, mix_rgb};

const MARGIN: f32 = 32.;
const FINGERS: [&[usize]; 6] = [
	&[0, 1, 2, 3, 4],
	&[0, 5, 6, 7, 8],
	&[9, 10, 11, 12],
	&[13, 14, 15, 16],
	&[0, 17, 18, 19, 20],
	&[5, 9, 13, 17],
];

pub(super) struct Layout {
	left: f32,
	width: f32,
	top: f32,
	bottom: f32,
	side: Bounds,
	wing: f32,
}

impl Layout {
	pub(super) fn new(fw: f32, fh: f32, running: bool) -> Self {
		let side_w = (fw * 0.247).clamp(290., 336.);
		let side = area(fw - MARGIN - side_w, HEADER_H + 28., side_w, fh - HEADER_H - 56.);
		let wing = fh - 84.;
		let width = if running { side.x - MARGIN - 40. } else { fw - MARGIN * 2. };
		Self {
			left: MARGIN,
			width,
			top: HEADER_H + 96.,
			bottom: wing - 24.,
			side,
			wing,
		}
	}
}

/// 動かない空。並びが変わるまで描き直さない。
pub(super) fn draw_night(ui: &mut Painter<'_>, sky: &Layout, w: f32, h: f32) {
	let p = ui.p;
	let (cx, cy) = (sky.left + sky.width * 0.5, (sky.top + sky.bottom) * 0.5);
	let wash = if p.is_dark { 0.34 } else { 0.24 };
	ui.run_clipped(|c| {
		c.radial_gradient(cx, cy, sky.width * 0.62, h * 0.52, p.key_primary, wash, p.bg, 0.);
		c.radial_gradient(
			cx,
			h + 30.,
			w * 0.62,
			190.,
			mix_rgb(p.key_bright, 0x5fd0c0, 0.4),
			wash * 0.55,
			p.bg,
			0.,
		);
	});
	let mut seed = 20_260_101u32;
	let mut next = || {
		seed ^= seed << 13;
		seed ^= seed >> 17;
		seed ^= seed << 5;
		(seed % 10_000) as f32 / 10_000.
	};
	let ink = if p.is_dark { 0xe4eeff } else { p.key_primary };
	for _ in 0..150 {
		let (x, y, r, a) = (next() * w, next() * h, 0.4 + next() * 0.8, 0.10 + next() * 0.38);
		ui.circle(x, y, r, ink, a, 0.);
	}
}

/// 動きの元ごとの色。1つ目は空の色、その次からは見分けやすい色。
fn tint(ui: &Painter<'_>, index: usize) -> u32 {
	let dark = [0xbfe0ff, 0xffb3cf, 0x9af0c4, 0xe0c4ff];
	let light = [0x2f63b8, 0xb03f70, 0x1d7d5a, 0x7048b0];
	(if ui.p.is_dark { dark } else { light })[index % 4]
}

/// 1人分の場所。肩の中央と、肩幅の画面での長さ。
fn places(sky: &Layout, count: usize) -> (f32, f32, impl Fn(usize) -> Point) {
	let slot = sky.width / count.max(1) as f32;
	let unit = ((sky.bottom - sky.top - 34.) / 3.05).min(slot / 2.8);
	let (left, y) = (sky.left, sky.top + (sky.bottom - sky.top - 34.) * 0.5 + unit * 0.3);
	(slot, unit, move |i| [left + slot * (i as f32 + 0.5), y])
}

fn asleep_unit(sky: &Layout) -> f32 {
	((sky.bottom - sky.top) / 3.3).min(210.)
}

/// 姿が動いても変わらない所。
pub(super) fn compass(ui: &mut Painter<'_>, sky: &Layout) {
	let p = ui.p;
	let r = ((sky.bottom - sky.top) * 0.5).min(sky.width * 0.43);
	if r < 105. {
		return;
	}
	let x = sky.left + sky.width * 0.5;
	let y = sky.top + r;
	ui.circle(x, y, r, p.key_bright, 0.74, 1.5);
	ui.circle(x, y, r + 6., p.key_primary, 0.56, 1.);
	let mut last = None;
	for i in 0..=160 {
		let (s, c) = (i as f32 * std::f32::consts::TAU / 160.).sin_cos();
		let next = [x + r * (1.3 * c + 0.10 * s), y + r * (0.41 * s - 0.37 * c)];
		if let Some(prev) = last {
			thread(ui, &[prev, next], 1., p.key_bright, 0.24);
		}
		last = Some(next);
		if i == 160 {
			break;
		}
		let inner = r - if i % 10 == 0 {
			13.
		} else if i % 5 == 0 {
			8.
		} else {
			4.
		};
		ui.line(x + inner * c, y + inner * s, x + r * c, y + r * s, 1., p.key_bright, 0.7);
		if i % 40 == 0 {
			let (a, b) = (x + r * c, y + r * s);
			ui.line(a - 9., b, a + 9., b, 1.7, 0xeeb85e, 1.);
			ui.line(a, b - 9., a, b + 9., 1.7, 0xeeb85e, 1.);
			star(ui, [a, b], 4.5, 0xedb356, 1.);
		} else if i % 10 == 0 {
			ui.circle(x + c * (r + 5.), y + s * (r + 5.), 2.4, 0xeeb85e, 1., 0.);
		}
	}
}

fn part_icon(ui: &mut Painter<'_>, name: &Msg, x: f32, y: f32, color: u32) {
	let mut segment = |a: f32, b: f32, c: f32, d: f32| ui.line(x + a, y + b, x + c, y + d, 1.6, color, 1.);
	match name {
		Msg::PartArms => {
			segment(-11., -6., 0., 6.);
			segment(0., 6., 11., -6.);
		}
		Msg::PartLeftHand | Msg::PartRightHand => {
			let d = if matches!(name, Msg::PartLeftHand) { 1. } else { -1. };
			for i in 0..4 {
				let a = i as f32 * 4. - 6.;
				segment(a, -10. + (a + d * 2.).abs() * 0.6, a, 1.);
			}
			segment(-6. * d, 3., -11. * d, -1.);
			segment(-11. * d, -1., -4. * d, 9.);
			segment(-4. * d, 9., 4. * d, 9.);
			segment(4. * d, 9., 6. * d, 1.);
		}
		Msg::PartHead | Msg::PartFace => {
			if matches!(name, Msg::PartFace) {
				segment(-4., -2., -2., -2.);
				segment(2., -2., 4., -2.);
				segment(-2., 3., 2., 3.);
			} else {
				segment(-4., -6., -6., -12.);
				segment(4., -6., 6., -12.);
			}
			ui.circle(x, y, 8., color, 1., 1.4);
		}
		_ => {
			for i in -2..=2 {
				let a = i as f32 * 4.;
				let h = 9. - a.abs() * 0.7;
				segment(a, -h, a, h);
			}
		}
	}
}

pub(super) fn draw_still(ui: &mut Painter<'_>, fw: f32, fh: f32, people: &[Person]) {
	let s = ui.state;
	let now = Instant::now();
	let sky = Layout::new(fw, fh, !s.capturers.is_empty());
	let (title, sub) = s.sky_heading(now);
	if people.is_empty() {
		draw_first_step(ui, &sky, sky.left + sky.width * 0.5, sky.top + asleep_unit(&sky) * 2.05);
	} else {
		let (slot, _, place) = places(&sky, people.len());
		for (i, person) in people.iter().enumerate().filter(|_| people.len() > 1) {
			let names = person
				.members
				.iter()
				.map(|&m| s.capturers[m].name.as_str())
				.collect::<Vec<_>>()
				.join(" ＋ ");
			ui.text_center(
				area(place(i)[0] - slot * 0.5 + 8., sky.bottom - 26., slot - 16., 24.),
				14.,
				true,
				ui.p.text,
				&names,
			);
		}
		draw_side(ui, sky.side);
	}
	ui.heading(area(MARGIN, HEADER_H + 14., fw - MARGIN * 2., 44.), 32., ui.p.text, &title);
	ui.text(MARGIN + 1., HEADER_H + 60., sky.width, 24., 15., false, ui.p.text_secondary, &sub);
	draw_face_steps(ui, sky.width);
	draw_sources(ui, &sky);
}

/// 表情と目を合わせている間の、済んだ数と、いまの顔の進みぐあい。
fn draw_face_steps(ui: &mut Painter<'_>, width: f32) {
	let s = ui.state;
	let Some(Calibration::Face(_, step)) = s.sky.calibration else {
		return;
	};
	let (y, gap) = (HEADER_H + 94., 8.);
	let w = (width.min(520.) + gap) / FACE_STEPS.len() as f32 - gap;
	for i in 0..FACE_STEPS.len() {
		let x = MARGIN + i as f32 * (w + gap);
		let done = match i.cmp(&step) {
			std::cmp::Ordering::Less => 1.,
			std::cmp::Ordering::Equal => s.sky.face.map_or(0., |f| f.held),
			std::cmp::Ordering::Greater => 0.,
		};
		ui.line(x, y, x + w, y, 5., ui.p.divider, 0.8);
		if done > 0. {
			ui.line(x, y, x + w * done, y, 5., ui.p.gold, 1.);
		}
	}
}

/// 動くうさぎ。文字や一覧には重ねない。
pub(super) fn draw_moving(ui: &mut Painter<'_>, fw: f32, fh: f32, people: &[Person]) {
	let s = ui.state;
	let sky = Layout::new(fw, fh, !s.capturers.is_empty());
	if people.is_empty() {
		let asleep = Person {
			asleep: true,
			..Person::default()
		};
		let unit = asleep_unit(&sky);
		figure(ui, &asleep, [sky.left + sky.width * 0.5, sky.top + unit * 1.72], unit * 1.12, true);
		return;
	}
	let (slot, unit, place) = places(&sky, people.len());
	let foot = if people.len() > 1 { sky.bottom - 30. } else { sky.bottom + 12. };
	for (i, person) in people.iter().enumerate() {
		let o = place(i);
		let posing = s.sky.calibration.filter(|c| c.posture()).is_some_and(|c| {
			person
				.members
				.iter()
				.any(|&m| s.capturers[m].id == c.id() && s.uses(&s.capturers[m]).arms)
		});
		let room = area(o[0] - slot * 0.5 - 20., HEADER_H + 88., slot + 40., foot - HEADER_H - 88.);
		ui.with_clip(room, |ui| {
			if posing {
				guide(ui, o, unit);
			}
			figure(ui, person, o, unit, false);
		});
	}
}

/// 「いまの姿」。選んでいる元だけのうさぎ。
pub(super) fn draw_mirror(ui: &mut Painter<'_>, b: Bounds) {
	let s = ui.state;
	let Some(at) = s
		.running(s.selected_profile)
		.and_then(|c| s.capturers.iter().position(|o| o.id == c.id))
	else {
		return;
	};
	let person = s.alone(at, Instant::now());
	let unit = 78.;
	ui.with_clip(area(b.x + 2., b.y + 2., b.w - 4., b.h - 34.), |ui| {
		figure(ui, &person, [b.x + b.w * 0.5, b.y + 158.], unit, false)
	});
}

fn draw_first_step(ui: &mut Painter<'_>, sky: &Layout, cx: f32, y: f32) {
	let s = ui.state;
	let together = s.starters();
	let (label, action) = match s.current_profile() {
		Some(_) if together.len() > 1 => {
			let names: Vec<_> = together.iter().map(|i| s.profiles[*i].name()).collect();
			let all = s.i18n.format(Msg::SkyStart, &[("name", &names.join(s.i18n.tr(Msg::NameJoin)))]);
			let count = s.i18n.format(Msg::SkyStartMany, &[("count", &names.len().to_string())]);
			let fits = ui.text_w(&all, 15., true) + 56. < sky.width;
			(if fits { all } else { count }, Action::LaunchTogether)
		}
		Some(p) => (
			s.i18n.format(Msg::SkyStart, &[("name", &p.name())]),
			Action::LaunchProfile(s.selected_profile),
		),
		None => (s.i18n.tr(Msg::SkyPick).to_string(), Action::AddSource),
	};
	let w = ui.text_w(&label, 15., true) + 56.;
	ui.key_button(area(cx - w * 0.5, y, w, 48.), &label, action, true);
	let hint = s.i18n.tr(Msg::SkyHint).to_string();
	ui.text_center(area(sky.left, y + 60., sky.width, 24.), 14., false, ui.p.text_secondary, &hint);
}

/// 合わせる姿勢の手本。
fn guide(ui: &mut Painter<'_>, o: Point, unit: f32) {
	let ink = ui.p.gold;
	for side in [-1., 1.] {
		let points = [[0.5, 0.], [1.09, -0.41], [0.62, -0.88], [0.62, -1.2]].map(|[x, y]: Point| [o[0] + side * x * unit, o[1] + y * unit]);
		for pair in points.windows(2) {
			dashes(ui, pair[0], pair[1], ink, 0.75);
		}
	}
}

fn dashes(ui: &mut Painter<'_>, a: Point, b: Point, color: u32, alpha: f32) {
	let length = (b[0] - a[0]).hypot(b[1] - a[1]);
	let count = (length / 11.).ceil().max(1.) as usize;
	for i in 0..count {
		let at = |k: f32| [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k];
		let (p, q) = (at(i as f32 / count as f32), at((i as f32 + 0.5) / count as f32));
		ui.line(p[0], p[1], q[0], q[1], 1.6, color, alpha);
	}
}

fn star(ui: &mut Painter<'_>, at: Point, r: f32, color: u32, alpha: f32) {
	let core = if ui.p.is_dark { 0xffffff } else { color };
	let halo = if ui.p.is_dark { 0.46 } else { 0.26 };
	ui.run_clipped(|c| c.radial_gradient(at[0], at[1], r * 4., r * 4., color, halo * alpha, color, 0.));
	ui.circle(at[0], at[1], r, core, alpha, 0.);
}

fn thread(ui: &mut Painter<'_>, points: &[Point], width: f32, color: u32, alpha: f32) {
	for pair in points.windows(2) {
		ui.line(pair[0][0], pair[0][1], pair[1][0], pair[1][1], width, color, alpha);
	}
}

/// 面を薄く塗る。1行を4段に分け、輪郭との交点から左右の端だけを求める。
///
/// 画素ごとに内外を判定する `polygon_alpha` は、輪郭の点が多い大きな面では1コマに
/// 十数ミリ秒かかる。うさぎは毎秒30回描くので、ここだけ軽い塗り方をする。
fn fill(ui: &mut Painter<'_>, points: &[Point], color: u32, alpha: f32) {
	const ROWS: usize = 4;
	let k = ui.scale;
	let height = ui.pixels.len() / ui.stride;
	let (mut top, mut bottom, mut left, mut right) = (0., height as f32, 0., ui.stride as f32);
	if let Some(c) = ui.clip {
		(top, bottom) = (f32::max(top, c.y * k), f32::min(bottom, c.bottom() * k));
		(left, right) = (f32::max(left, c.x * k), f32::min(right, c.right() * k));
	}
	let ys = points.iter().map(|p| p[1] * k);
	let first = ys.clone().fold(f32::INFINITY, f32::min).max(top).floor().max(0.) as usize;
	let last = ys.fold(f32::NEG_INFINITY, f32::max).min(bottom).ceil().max(0.) as usize;
	if first >= last || left >= right {
		return;
	}
	// 各走査線では、その高さと交差する辺だけを調べる。上下の端は従来通り [min, max)。
	struct Edge {
		top: f32,
		bottom: f32,
		x: f32,
		y: f32,
		dy: f32,
		dx: f32,
	}
	let mut edges = Vec::with_capacity(points.len());
	for (a, b) in points.iter().zip(points.iter().cycle().skip(1)) {
		let (ay, by) = (a[1] * k, b[1] * k);
		if ay != by {
			edges.push(Edge { top: ay.min(by), bottom: ay.max(by), x: a[0] * k, y: ay, dy: by - ay, dx: b[0] - a[0] });
		}
	}
	edges.sort_unstable_by(|a, b| a.top.total_cmp(&b.top));
	let mut pending = edges.as_slice();
	let mut active = Vec::with_capacity(8);
	let mut cover = vec![0f32; ui.stride];
	let mut cross = Vec::with_capacity(8);
	for y in first..last.min(height) {
		let (mut from, mut to) = (ui.stride, 0);
		for row in 0..ROWS {
			let at = y as f32 + (row as f32 + 0.5) / ROWS as f32;
			if at < top || at >= bottom {
				continue;
			}
			while let Some((edge, rest)) = pending.split_first() {
				if edge.top > at {
					break;
				}
				active.push(edge);
				pending = rest;
			}
			active.retain(|edge| edge.bottom > at);
			cross.clear();
			for edge in &active {
				cross.push(edge.x + (at - edge.y) / edge.dy * edge.dx * k);
			}
			cross.sort_unstable_by(f32::total_cmp);
			for pair in cross.as_chunks::<2>().0 {
				let (l, r) = (pair[0].max(left), pair[1].min(right));
				if r <= l {
					continue;
				}
				let (start, end) = (l as usize, (r.ceil() as usize).min(ui.stride));
				for (x, part) in cover[start..end].iter_mut().enumerate().map(|(i, c)| ((start + i) as f32, c)) {
					*part += ((x + 1.).min(r) - x.max(l)) / ROWS as f32;
				}
				(from, to) = (from.min(start), to.max(end));
			}
		}
		if from >= to {
			continue;
		}
		let line = y * ui.stride;
		for (pixel, part) in ui.pixels[line + from..line + to].iter_mut().zip(&mut cover[from..to]) {
			if *part > 0. {
				*pixel = mix_rgb(*pixel, color, (*part * alpha).min(1.));
			}
			*part = 0.;
		}
	}
}

/// 点をなめらかにつなぐ (Catmull-Rom)。
fn smooth(points: &[Point], steps: usize) -> Vec<Point> {
	let last = points.len() - 1;
	let mut out = Vec::with_capacity(last * steps + 1);
	for i in 0..last {
		let [a, b, c, d] = [points[i.saturating_sub(1)], points[i], points[i + 1], points[(i + 2).min(last)]];
		for step in 0..steps {
			let t = step as f32 / steps as f32;
			let mix = |k: usize| {
				0.5 * (2. * b[k]
					+ (c[k] - a[k]) * t
					+ (2. * a[k] - 5. * b[k] + 4. * c[k] - d[k]) * t * t
					+ (3. * b[k] - a[k] - 3. * c[k] + d[k]) * t * t * t)
			};
			out.push([mix(0), mix(1)]);
		}
	}
	out.push(points[last]);
	out
}

fn figure(ui: &mut Painter<'_>, person: &Person, o: Point, unit: f32, head_only: bool) {
	let at = |p: Point| [o[0] + p[0] * unit, o[1] + p[1] * unit];
	let first = tint(ui, person.members.first().copied().unwrap_or(0));
	let calm = if person.asleep && !head_only { 0.5 } else { 1. };
	let weight = (unit / 170.).clamp(0.6, 1.3);
	if !head_only {
		let body = person.arms.iter().flatten().next().map_or(first, |(_, i)| tint(ui, *i));
		let shoulders = [0, 1].map(|side| person.arms[side].as_ref().map_or([side as f32 - 0.5, 0.], |(arm, _)| arm[0]));
		let neck = [
			(shoulders[0][0] + shoulders[1][0]) * 0.5,
			(shoulders[0][1] + shoulders[1][1]) * 0.5 - 0.06,
		];
		thread(ui, &[at(shoulders[0]), at(neck), at(shoulders[1])], 1.6, body, 0.72 * calm);
		for (side, shoulder) in shoulders.into_iter().enumerate() {
			// 胴は、下へ消えていく線だけ。
			let hip = [shoulder[0] * 0.72, shoulder[1] + 0.9];
			for step in 0..6 {
				let k = |n: usize| {
					let t = n as f32 / 6.;
					at([shoulder[0] + (hip[0] - shoulder[0]) * t, shoulder[1] + (hip[1] - shoulder[1]) * t])
				};
				thread(ui, &[k(step), k(step + 1)], 1.4, body, 0.40 * calm * (1. - step as f32 / 6.));
			}
			star(ui, at(shoulder), 4.4 * weight, body, calm);
			let hand = person.hands[side].as_ref();
			if let Some((arm, i)) = &person.arms[side] {
				let color = tint(ui, *i);
				let wrist = hand.filter(|(h, _)| h.fresh).map_or(arm[2], |(h, _)| h.points[0]);
				thread(ui, &[at(arm[0]), at(arm[1]), at(wrist)], 1.6, color, 0.72);
				star(ui, at(arm[1]), 3.8 * weight, color, 1.);
				if hand.is_none() {
					star(ui, at(wrist), 3. * weight, color, 0.9);
				}
			}
			if let Some((hand, i)) = hand {
				let color = tint(ui, *i);
				let joints = hand.points.map(at);
				for finger in FINGERS {
					for pair in finger.windows(2) {
						let segment = [joints[pair[0]], joints[pair[1]]];
						if hand.fresh {
							thread(ui, &segment, 1.4, color, 0.78);
						} else {
							dashes(ui, segment[0], segment[1], color, 0.24);
						}
					}
				}
				for (n, &point) in joints.iter().enumerate() {
					let r = if n == 0 {
						3.2
					} else if n % 4 == 0 {
						2.6
					} else {
						1.7
					};
					star(ui, point, r * weight, color, if hand.fresh { 1. } else { 0.28 });
				}
			}
		}
		star(ui, at(neck), 2.4 * weight, body, calm);
		let color = person.head.map_or(first, |(_, i)| tint(ui, i));
		let head = person.head.map_or(REST, |(h, _)| h);
		thread(
			ui,
			&[at(neck), at([head.center[0] * 0.7, head.center[1] + 0.32])],
			1.6,
			color,
			0.5 * calm,
		);
	}
	let color = person
		.head
		.map(|(_, i)| i)
		.or(person.face.map(|(_, i)| i))
		.map_or(first, |i| tint(ui, i));
	let mouth = person.mouth.map(|(open, i)| (open, tint(ui, i)));
	// 表情を送らない元でも、動いているなら目は開けておく。
	let plain = Face {
		eyes: [1.; 2],
		brow: 0.,
		smile: 0.3,
		mouth: 0.,
	};
	let awake = (!person.asleep && (person.head.is_some() || person.face.is_some())).then(|| person.face.map_or(plain, |(f, _)| f));
	let face_color = person.face.map_or(color, |(_, i)| tint(ui, i));
	let head = person.head.filter(|_| !person.asleep).map_or(REST, |(h, _)| h);
	// 顔をとらえていない人は、眠った顔のまま薄くする。
	let alpha = if head_only || awake.is_some() { 1. } else { 0.45 };
	bunny(ui, head, awake, mouth, at(head.center), unit, color, face_color, alpha);
}

const REST: Head = Head {
	center: [0., -0.68],
	width: 0.42,
	roll: 0.,
	yaw: 0.,
	pitch: 0.,
};

/// うさぎの顔。素顔の線はなぞらず、向き・目・口の動きだけを移す。
#[allow(clippy::too_many_arguments)]
fn bunny(
	ui: &mut Painter<'_>,
	head: Head,
	face: Option<Face>,
	mouth: Option<(f32, u32)>,
	c: Point,
	unit: f32,
	color: u32,
	face_color: u32,
	alpha: f32,
) {
	let p = ui.p;
	let w = (head.width.clamp(0.34, 0.52) * 1.5) * unit;
	let (sin, cos) = head.roll.clamp(-1.2, 1.2).sin_cos();
	let turn = head.yaw.clamp(-0.9, 0.9);
	let nod = -head.pitch.clamp(-0.7, 0.7) * 0.16;
	let lift = 0.1;
	let at = |u: f32, v: f32| [c[0] + (u * cos - (v - lift) * sin) * w, c[1] + (u * sin + (v - lift) * cos) * w];
	let rose = if p.is_dark { 0xffa9c4 } else { 0xc65680 };
	let weight = (w / 165.).clamp(0.55, 1.4);
	// 耳は、振り向くと遅れてなびくように反対へ傾く。
	for m in [-1., 1.] {
		let lean = |u: f32, v: f32| at(m * u + turn * 0.1 - turn * 0.25 * (-v - 0.4), v);
		let ear = [
			[0.13, -0.5],
			[0.13, -0.95],
			[0.24, -1.36],
			[0.38, -1.4],
			[0.45, -1.05],
			[0.4, -0.42],
		]
		.map(|[u, v]| lean(u, v));
		let curve = smooth(&ear, 6);
		fill(ui, &curve, color, 0.10 * alpha);
		thread(ui, &curve, 2., color, 0.8 * alpha);
		let inner = [[0.21, -0.6], [0.23, -0.95], [0.31, -1.2], [0.34, -0.95], [0.31, -0.6]].map(|[u, v]| lean(u, v));
		thread(ui, &smooth(&inner, 5), 1.3, rose, 0.5 * alpha);
		for (point, r) in ear.into_iter().zip([2.2, 1.8, 2.4, 4.2, 2., 2.2]) {
			star(ui, point, r * weight, color, alpha);
		}
	}
	let round = |n: usize, k: f32| {
		let t = k / n as f32 * std::f32::consts::TAU + 0.26;
		at(t.cos() * 0.55, 0.03 + t.sin() * 0.55)
	};
	let outline: Vec<Point> = (0..=48).map(|k| round(48, k as f32)).collect();
	fill(ui, &outline, color, 0.11 * alpha);
	thread(ui, &outline, 2., color, 0.76 * alpha);
	for k in 0..12 {
		star(
			ui,
			round(12, k as f32),
			if k % 3 == 0 { 2.7 } else { 1.8 } * weight,
			color,
			0.9 * alpha,
		);
	}
	// 顔の部品は、丸い頭に沿って回す。横を向いても輪郭からはみ出さない。
	let around = |rest: f32| 0.52 * (rest + turn * 0.75).sin();
	let look = around(0.);
	// ここから下は表情。頭と別の元から来ていれば、その色で描く。
	let color = face_color;
	let brow = face.map_or(0., |f| f.brow.clamp(-0.6, 1.) * 0.07);
	for (m, open) in [(-1., face.map_or(0., |f| f.eyes[0])), (1., face.map_or(0., |f| f.eyes[1]))] {
		let (u, v) = (around(m * 0.46), 0.02 + nod);
		if open > 0.32 {
			let (z, r) = (at(u, v), w * 0.135);
			ui.run_clipped(|c| {
				c.radial_gradient(
					z[0],
					z[1],
					r * 1.5,
					r * 1.5,
					color,
					if p.is_dark { 0.6 } else { 0.25 } * alpha,
					color,
					0.,
				)
			});
			let ink = if p.is_dark { 0xffffff } else { mix_rgb(color, 0x000000, 0.25) };
			let spark: Vec<Point> = (0..8)
				.map(|k| {
					let t = k as f32 * std::f32::consts::FRAC_PI_4;
					let long = if k % 2 == 1 {
						0.3
					} else if k % 4 == 0 {
						1.
					} else {
						0.72
					};
					at(
						u + t.sin() * long * 0.135,
						v - t.cos() * long * 0.135 * (0.35 + 0.65 * open.min(1.)),
					)
				})
				.collect();
			fill(ui, &spark, ink, alpha);
		} else {
			thread(
				ui,
				&smooth(&[at(u - 0.09, v), at(u, v + 0.05), at(u + 0.09, v)], 6),
				2.8 * weight.max(0.8),
				color,
				alpha,
			);
		}
		let top = v - 0.2 - brow;
		thread(
			ui,
			&smooth(&[at(u - 0.08, top + 0.015), at(u, top - 0.02), at(u + 0.08, top + 0.015)], 5),
			2.,
			color,
			0.7 * alpha,
		);
		// 向こう側へ回った頬は消える。
		let hidden = ((m * 0.76 + turn * 0.75).abs() - 1.).max(0.) * 4.;
		let cheek = at(around(m * 0.76), 0.2 + nod);
		ui.circle(cheek[0], cheek[1], w * 0.07, rose, 0.30 * alpha * (1. - hidden).max(0.), 0.);
	}
	star(ui, at(look, 0.17 + nod), 2.2 * weight, rose, alpha);
	let (open, ink) = mouth
		.filter(|_| face.is_some() || !mouth.is_some_and(|m| m.0 == 0.))
		.unwrap_or((0., color));
	let y = 0.27 + nod;
	if open > 0.08 {
		let wide = 0.05 + face.map_or(0., |f| f.smile) * 0.03;
		let tall = 0.02 + open.min(1.) * 0.1;
		let lips: Vec<Point> = (0..=20)
			.map(|k| {
				let t = k as f32 / 20. * std::f32::consts::TAU;
				at(look + t.cos() * wide, y + tall * 0.8 + t.sin() * tall)
			})
			.collect();
		fill(ui, &lips, ink, 0.22 * alpha);
		thread(ui, &lips, 2.4, ink, alpha);
	} else {
		let curl = 0.032 + face.map_or(0.2, |f| f.smile) * 0.03;
		let line = [
			[-0.13, -0.01],
			[-0.105, curl * 0.75],
			[-0.06, curl],
			[-0.018, curl * 0.6],
			[0., 0.],
			[0.018, curl * 0.6],
			[0.06, curl],
			[0.105, curl * 0.75],
			[0.13, -0.01],
		];
		let line = line.map(|[a, b]| at(look + a, y + b));
		thread(ui, &smooth(&line, 4), 2.4, ink, alpha);
	}
}

/// 下の並び。動いている元と、始められる元。
fn draw_sources(ui: &mut Painter<'_>, sky: &Layout) {
	let s = ui.state;
	let p = ui.p;
	let title = s.i18n.tr(Msg::SkySources).to_string();
	let y = sky.wing;
	ui.text(MARGIN, y, 90., 56., 14., false, p.text_muted, &title);
	let mut x = MARGIN + ui.text_w(&title, 14., false) + 16.;
	let limit = sky.left + sky.width - 66.;
	let mut items: Vec<(String, String, Option<u32>, bool, Action)> = Vec::new();
	let selected = s.sky_selected().map(|(i, _)| i);
	for (i, c) in s.capturers.iter().enumerate() {
		let (state, _) = condition_label(s.condition(c));
		items.push((
			c.name.clone(),
			s.i18n.tr(state).to_string(),
			Some(tint(ui, i)),
			selected == Some(i),
			Action::PickSource(c.id),
		));
	}
	let idle = s.i18n.tr(Msg::SkyIdle).to_string();
	// まとめて始める時は、1つだけでも始められるように全部を並べる。
	let gold = (s.capturers.is_empty() && s.starters().len() < 2).then_some(s.selected_profile);
	for (i, profile) in s.profiles.iter().enumerate() {
		if !s.capturers.iter().any(|c| c.profile_id == profile.id) && gold != Some(i) {
			items.push((profile.name(), idle.clone(), None, false, Action::LaunchProfile(i)));
		}
	}
	let mut hidden = 0;
	for (name, state, dot, on, action) in items {
		let name_w = ui.text_w(&name, 14., true).max(ui.text_w(&state, 12.5, false)).min(170.);
		let w = name_w + 54.;
		if hidden > 0 || x + w > limit {
			hidden += 1;
			continue;
		}
		let b = area(x, y, w, 56.);
		if on {
			ui.glow(b, 12., 10., p.key_bright, 0.32);
		}
		ui.plate(b, action, true);
		if on {
			ui.grad(b, 12., p.key_primary, p.card_selected, 90., 0.28);
			ui.rect(b, 12., p.key_bright, 1., 1.6);
		}
		ui.circle(b.x + 20., b.y + 28., 14., p.input_bg, 1., 0.);
		ui.circle(b.x + 20., b.y + 28., 14., p.key_bright, 0.62, 1.);
		match dot {
			Some(color) => ui.circle(b.x + 20., b.y + 28., 5., color, 1., 0.),
			None => ui.run_clipped(|c| {
				c.polygon_alpha(
					&[[b.x + 17., b.y + 22.], [b.x + 17., b.y + 34.], [b.x + 26., b.y + 28.]],
					p.text,
					1.,
				)
			}),
		}
		ui.text(b.x + 37., b.y + 7., name_w + 8., 22., 14., true, p.text, &name);
		ui.text(b.x + 37., b.y + 29., name_w + 8., 18., 12.5, false, p.text_muted, &state);
		ui.hit(action, b);
		x += w + 10.;
	}
	if hidden > 0 {
		let more = s.i18n.format(Msg::SkyMore, &[("count", &hidden.to_string())]);
		let w = (ui.text_w(&more, 13., false) + 24.).min((limit - x).max(56.));
		let b = area(x, y, w, 56.);
		ui.text_center(b, 13., false, p.text_secondary, &more);
		ui.hit(Action::Tab(Tab::Sources), b);
		x += w + 6.;
	}
	let add = area(x, y, 56., 56.);
	ui.plate(add, Action::AddSource, false);
	let (cx, cy) = add.center();
	ui.line(cx - 7., cy, cx + 7., cy, 1.6, p.text_secondary, 1.);
	ui.line(cx, cy - 7., cx, cy + 7., 1.6, p.text_secondary, 1.);
	ui.hit(Action::AddSource, add);
}

fn condition_label(condition: Condition) -> (Msg, bool) {
	match condition {
		Condition::Good => (Msg::StateGood, true),
		Condition::Preparing => (Msg::StatePreparing, true),
		Condition::NoTarget => (Msg::StateNoTarget, false),
		Condition::Nobody => (Msg::StateNobody, true),
		Condition::NoSignal => (Msg::StateNoSignal, false),
	}
}

fn draw_side(ui: &mut Painter<'_>, b: Bounds) {
	let s = ui.state;
	let p = ui.p;
	let Some((_, c)) = s.sky_selected() else { return };
	// A fixed meridian separates the live constellation from the selected input.
	let edge = |i: usize| {
		let t = i as f32 / 40.;
		[b.x - 23. - 10. * (std::f32::consts::PI * t).sin(), b.y + b.h * t]
	};
	for i in 0..40 {
		let [x, y] = edge(i);
		let [nx, ny] = edge(i + 1);
		for offset in [0., 5.] {
			ui.line(x + offset, y, nx + offset, ny, 1., p.key_bright, 0.44);
		}
	}
	let [x, y] = edge(20);
	star(ui, [x, y], 4., 0xe8ad58, 1.);

	let condition = s.condition(c);
	let uses = s.uses(c);
	ui.text(b.x, b.y, b.w, 30., 20., true, p.text, &c.name);
	let mut y = b.y + 42.;
	// 次の一手がある時だけ、金のボタンを1つ出す。
	let help = match condition {
		Condition::NoSignal if c.health == Health::Stuck => Some((Msg::HelpRestart, Action::Restart(c.id))),
		Condition::NoSignal => Some((Msg::HelpCheckSource, Action::EditSource(c.id))),
		Condition::NoTarget => Some((Msg::HelpSetTarget, Action::EditTarget(c.id))),
		_ => None,
	};
	if let Some((label, action)) = help {
		ui.key_button(area(b.x, y, b.w, 48.), s.i18n.tr(label), action, true);
		y += 68.;
	}
	// 困り事は、大事な物を1つだけ。姿勢や表情を測っている間は、読ませない。
	if help.is_none()
		&& s.sky.calibration.is_none()
		&& matches!(condition, Condition::Good | Condition::Nobody)
		&& let Some(notice) = c.notices.first()
	{
		let text = s.camera_advice(c, *notice);
		let style = TextStyle::new(13.).line_height(21.).lines(4);
		y += ui.block(b.x, y - 4., b.w, &text, &style, p.text_secondary) + 12.;
	}
	let title = s.i18n.tr(Msg::SideParts).to_string();
	ui.text(b.x, y, b.w, 22., 14., true, p.text, &title);
	y += 28.;
	let live = matches!(condition, Condition::Good | Condition::NoTarget | Condition::Nobody);
	let part = |used: bool, names: &[&str]| {
		if !used {
			(Msg::PartUnused, None)
		} else if live && names.iter().any(|n| c.seen.contains(*n)) {
			(Msg::PartSeen, Some(true))
		} else {
			(Msg::PartHidden, Some(false))
		}
	};
	let rows = if uses.voice_only() {
		vec![(
			Msg::PartMouth,
			if live {
				(Msg::PartHeard, Some(true))
			} else {
				(Msg::PartHidden, Some(false))
			},
		)]
	} else {
		vec![
			(Msg::PartHead, part(uses.head, &["Head"])),
			(Msg::PartFace, part(uses.face, &["Face", "Eyes"])),
			(Msg::PartArms, part(uses.arms, &["LeftArm", "RightArm"])),
			(Msg::PartLeftHand, part(uses.hands, &["LeftHand"])),
			(Msg::PartRightHand, part(uses.hands, &["RightHand"])),
		]
	};
	let mut rows = rows;
	if uses.mouth && !uses.voice_only() {
		let state = if live && s.hears(c) {
			(Msg::PartHeard, Some(true))
		} else {
			(Msg::StateNoSignal, Some(false))
		};
		rows.insert(2, (Msg::PartVoice, state));
	}
	for (name, (value, seen)) in rows {
		let color = if seen == Some(true) { p.key_bright } else { p.text_muted };
		ui.line(b.x - 10., y, b.x - 10., y + 42., 1., p.key_primary, 0.65);
		ui.circle(b.x - 10., y + 21., 3., color, 1., 0.);
		part_icon(ui, &name, b.x + 14., y + 21., color);
		y = row(
			ui,
			area(b.x + 34., b.y, b.w - 34., b.h),
			y,
			s.i18n.tr(name),
			s.i18n.tr(value),
			seen,
			seen.is_some(),
		);
	}
	y += 20.;
	let title = s.i18n.tr(Msg::SideTargets).to_string();
	ui.text(b.x, y, b.w, 22., 14., true, p.text, &title);
	y += 28.;
	let on = s.profile_of(c).map(|p| p.targets()).unwrap_or_default();
	let targets = [
		("U.N. Avatar", on[0], c.zenoh_fps),
		("VMC", on[1], c.vmc_fps),
		("VRChat", on[2], c.osc_fps),
	];
	let mut any = false;
	for (name, _, rate) in targets.into_iter().filter(|t| t.1) {
		any = true;
		let sending = rate > 0.5;
		y = row(
			ui,
			b,
			y,
			name,
			s.i18n.tr(if sending { Msg::TargetSending } else { Msg::TargetWaiting }),
			Some(sending),
			true,
		);
	}
	if !any {
		row(ui, b, y, s.i18n.tr(Msg::TargetNone), "", None, false);
	}
	let y = b.bottom() - 46.;
	let mut x = b.x;
	let busy = s.sky.calibration.is_some();
	let mut buttons = Vec::new();
	if busy {
		// 場所を変えない。二度押しで、別のボタンを押してしまわないように。
		buttons.push(match s.sky.calibration {
			Some(Calibration::Record(_)) => (Msg::RecordEnd, Action::EndRecording),
			_ => (Msg::PoseCancel, Action::CancelPose),
		});
		if matches!(s.sky.calibration, Some(Calibration::Face(_, 1..))) && s.sky.face.is_some() {
			buttons.push((Msg::FaceSkip, Action::SkipFace));
		}
		if matches!(s.sky.calibration, Some(Calibration::FaceReady(_))) {
			buttons.push((Msg::FaceBegin, Action::BeginFace));
		}
	} else {
		if condition == Condition::Good && !uses.voice_only() {
			buttons.push((Msg::PoseStart, Action::Calibrate(c.id)));
		}
		buttons.push((Msg::SourceStop, Action::StopCapturer(c.id)));
		buttons.push((Msg::SourceMore, Action::EditSource(c.id)));
	}
	for (label, action) in buttons {
		let label = s.i18n.tr(label).to_string();
		let w = ui.text_w(&label, 13., true) + 32.;
		let strong = matches!(action, Action::BeginFace | Action::EndRecording);
		ui.key_button(area(x, y, w, 46.), &label, action, strong);
		x += w + 10.;
	}
}

/// 見えていない所は、困り事ではないので静かに出す。
fn row(ui: &mut Painter<'_>, b: Bounds, y: f32, name: &str, value: &str, lit: Option<bool>, strong: bool) -> f32 {
	let p = ui.p;
	ui.line(b.x, y, b.right(), y, 1., p.divider, 0.7);
	ui.text(b.x, y, 106., 42., 14., false, p.text_secondary, name);
	let x = b.x + 108.;
	let on = lit == Some(true);
	if !value.is_empty() {
		ui.circle(
			x + 4.,
			y + 21.,
			4.,
			if on { p.live } else { p.text_muted },
			1.,
			if on { 0. } else { 1.5 },
		);
	}
	ui.text(
		x + 17.,
		y,
		b.right() - x - 17.,
		42.,
		14.,
		on,
		if on {
			p.text
		} else if strong {
			p.text_secondary
		} else {
			p.text_muted
		},
		value,
	);
	y + 42.
}

#[cfg(test)]
mod tests {
	use super::fill;
	use crate::state::{AppState, Tab};
	use crate::theme::ThemePreference;
	use crate::ui::{FontSet, Painter};
	use unuit::area;

	#[test]
	fn a_shape_is_filled_evenly_and_stays_inside_its_clip() {
		let mut fonts: FontSet = crate::load_font_set().unwrap();
		let state = AppState::preview_sample(Tab::Home, ThemePreference::AnnularEclipse, "ja-JP");
		let mut pixels = vec![0u32; 40 * 40];
		let p = state.palette();
		let mut ui = Painter {
			pixels: &mut pixels,
			stride: 40,
			scale: 2.,
			fonts: &mut fonts,
			p,
			state: &state,
			hits: vec![],
			clip: Some(area(0., 0., 20., 7.)),
			region: None,
			list: None,
			caret: None,
		};
		fill(&mut ui, &[[2., 2.], [12., 2.], [12., 12.], [2., 12.]], 0xffffff, 0.5);
		let at = |x: usize, y: usize| pixels[y * 40 + x] & 255;
		assert!((126..=129).contains(&at(10, 8)), "{}", at(10, 8));
		assert_eq!(at(10, 8), at(22, 12));
		assert_eq!([at(3, 8), at(24, 8), at(10, 3), at(10, 14)], [0; 4]);
	}

	#[test]
	fn sky_changes_between_single_and_multiple_without_stale_marks() {
		let mut fonts = crate::load_font_set().unwrap();
		let mut pixels = vec![0; 1360 * 820];
		for n in [1, 2, 1, 0] {
			let mut s = AppState::preview_sample(Tab::Home, ThemePreference::AnnularEclipse, "ja-JP");
			s.show_sample(n);
			let out = crate::ui::render(&mut pixels, 1360, 820, 1., &mut fonts, &s, false);
			let warm = pixels.clone();
			fonts.backdrop = Default::default();
			s.show_sample(n);
			let fresh = crate::ui::render(&mut pixels, 1360, 820, 1., &mut fonts, &s, false);
			assert!(warm == pixels);
			assert_eq!(out.hits, fresh.hits);
		}
	}

	#[test]
	fn sky_sources_keep_their_targets() {
		use crate::state::Action;
		let mut fonts = crate::load_font_set().unwrap();
		let mut s = AppState::preview_sample(Tab::Home, ThemePreference::AnnularEclipse, "ja-JP");
		s.show_sample(2);
		let mut pixels = vec![0; 1360 * 820];
		for i in [1, 0] {
			let out = crate::ui::render(&mut pixels, 1360, 820, 1., &mut fonts, &s, false);
			let id = s.capturers[i].id;
			let a = Action::PickSource(id);
			let (x, y) = out.hits.iter().find(|(k, _)| *k == a).unwrap().1.center();
			assert_eq!(out.hits.iter().filter(|(_, r)| r.contains(x, y)).count(), 1);
			s.apply(a);
			assert_eq!(s.sky.selected, Some(id));
		}
	}

	#[test]
	fn the_window_reports_where_text_is_being_typed() {
		let mut fonts: FontSet = crate::load_font_set().unwrap();
		let mut state = AppState::preview_sample(Tab::Sources, ThemePreference::AnnularEclipse, "ja-JP");
		state.section = crate::knobs::Section::Targets;
		let mut pixels = vec![0u32; 1360 * 820];
		let mut draw = |state: &AppState, moved_only| crate::ui::render(&mut pixels, 1360, 820, 1., &mut fonts, state, moved_only);
		let out = draw(&state, false);
		assert!(out.caret.is_none());
		let (action, field) = *out
			.hits
			.iter()
			.find(|(a, _)| matches!(a, crate::state::Action::FocusField(_)))
			.unwrap();
		state.apply(action);
		for moved_only in [false, true] {
			let caret = draw(&state, moved_only).caret.expect("caret");
			assert!(field.contains(caret.x, caret.y), "{caret:?} is outside {field:?}");
		}
	}
}
