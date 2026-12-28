//! 重みを並べ替え、層を順に動かす。面は「縦・横・束」の順で、束は16の倍数にそろえる。
use crate::{
	kernel::{self, Gemm, Level, P},
	tflite::{Kind, Model},
};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug)]
struct Shape {
	h: usize,
	w: usize,
	c: usize,
}
impl Shape {
	fn of(s: &[usize]) -> Self {
		let n = |i: usize| s.len().checked_sub(i).map_or(1, |i| s[i]);
		assert!(s.len() < 4 || s[0] == 1);
		Self { h: n(3), w: n(2), c: n(1) }
	}
	fn s(&self) -> usize {
		self.c.next_multiple_of(P)
	}
	fn len(&self) -> usize {
		self.h * self.w * self.s()
	}
}
struct Window {
	k: [usize; 2],
	stride: [usize; 2],
	before: [usize; 2],
}
enum Do {
	Conv {
		win: Window,
		w: Vec<Line>,
		bias: Vec<Line>,
		lo: f32,
		hi: f32,
	},
	Depthwise {
		win: Window,
		w: Vec<Line>,
		bias: Vec<Line>,
		lo: f32,
		hi: f32,
	},
	Pair {
		op: Two,
		lo: f32,
		hi: f32,
	},
	Pool {
		win: Window,
	},
	Resize,
	Copy,
	Concat,
	ToSpace,
	Swap,
	Each(One),
	Prelu(Vec<Line>),
	Reduce {
		over: [bool; 3],
		mean: bool,
	},
}
#[derive(Clone, Copy)]
enum One {
	Relu,
	Neg,
	Sqrt,
	Rsqrt,
	Sigmoid,
}
#[derive(Clone, Copy)]
enum Two {
	Add,
	Sub,
	Mul,
	Div,
	SqDiff,
}
struct Step {
	act: Do,
	from: Vec<usize>,
	to: usize,
	all: Vec<Shape>,
	a: Shape,
	b: Shape,
}
#[derive(Clone, Copy)]
#[repr(align(64))]
pub struct Line([f32; P]);
fn lines(v: &[f32]) -> Vec<Line> {
	v.chunks(P)
		.map(|c| {
			let mut l = Line([0.; P]);
			l.0[..c.len()].copy_from_slice(c);
			l
		})
		.collect()
}
fn head(v: &[Line]) -> *const f32 {
	v.as_ptr().cast()
}
#[derive(Clone, Copy)]
struct Out(*mut f32);
impl Out {
	fn at(self, i: usize) -> *mut f32 {
		unsafe { self.0.add(i) }
	}
}
#[derive(Clone, Copy)]
struct In(*const f32);
impl In {
	fn at(self, i: usize) -> *const f32 {
		unsafe { self.0.add(i) }
	}
}

pub struct Net {
	steps: Vec<Step>,
	slots: Vec<Vec<Line>>,
	input: (usize, Shape),
	outputs: Vec<usize>,
	shapes: Vec<Shape>,
	zero: Vec<Line>,
	level: Level,
}

impl Net {
	/// `want` に無い出力だけのための層は、作らない。
	pub fn new(m: &Model, want: &[usize], level: Level) -> Self {
		let made: HashMap<usize, usize> = m.ops.iter().enumerate().map(|(i, o)| (o.outputs[0], i)).collect();
		let weight = |i: i32| match made.get(&(i as usize)) {
			None => m.values(i as usize),
			Some(&o) => {
				let j = m.ops[o].inputs[0];
				match (m.ops[o].kind, made.get(&(j as usize))) {
					(Kind::Dequant, Some(&q)) if m.ops[q].kind == Kind::Densify => m.dense(m.ops[q].inputs[0] as usize),
					(Kind::Dequant, _) => m.values(j as usize),
					(Kind::Densify, Some(&q)) => {
						let _ = q;
						panic!("densify after a layer")
					}
					(Kind::Densify, None) => m.dense(j as usize),
					k => panic!("not a weight {k:?}"),
				}
			}
		};
		let live = |i: i32| {
			i as usize == m.inputs[0]
				|| made
					.get(&(i as usize))
					.is_some_and(|&o| !matches!(m.ops[o].kind, Kind::Dequant | Kind::Densify))
		};
		// 要る層だけを、後ろからたどって選ぶ。
		let (mut need, mut todo) = (vec![false; m.ops.len()], want.to_vec());
		while let Some(t) = todo.pop() {
			if let Some(&o) = made.get(&t)
				&& !need[o]
			{
				need[o] = true;
				todo.extend(m.ops[o].inputs.iter().filter(|&&i| live(i)).map(|&i| i as usize));
			}
		}
		let shape = |i: usize| Shape::of(&m.tensors[i].shape);
		// 枠を足す層は、次の畳み込みへ含める。
		let mut pads: HashMap<usize, (usize, [usize; 2])> = HashMap::new();
		let mut steps = vec![];
		let mut fixed: HashMap<usize, Vec<Line>> = HashMap::new();
		for o in m
			.ops
			.iter()
			.zip(&need)
			.filter(|(o, n)| **n && !matches!(o.kind, Kind::Dequant | Kind::Densify))
			.map(|x| x.0)
		{
			let (mut from, to) = (o.inputs[0] as usize, o.outputs[0]);
			let act = |i| match m.byte(o.opt, i, 0) {
				0 => (f32::NEG_INFINITY, f32::INFINITY),
				1 => (0., f32::INFINITY),
				3 => (0., 6.),
				a => panic!("activation {a}"),
			};
			let b = shape(to);
			let mut window = |k: [usize; 2]| {
				let stride = [m.int(o.opt, 2, 1) as usize, m.int(o.opt, 1, 1) as usize];
				let mut before = [0; 2];
				if m.byte(o.opt, 0, 0) == 0 {
					let a = shape(from);
					for (i, (n, d)) in [(a.h, b.h), (a.w, b.w)].into_iter().enumerate() {
						before[i] = ((d - 1) * stride[i] + k[i]).saturating_sub(n) / 2;
					}
				}
				if let Some(&(src, p)) = pads.get(&from) {
					from = src;
					before = [before[0] + p[0], before[1] + p[1]];
				}
				Window { k, stride, before }
			};
			let act = match o.kind {
				Kind::Pad => {
					let p = m.values_i32(o.inputs[1] as usize);
					assert!(p[0] == 0 && p[1] == 0 && p[6] == 0);
					if p[7] == 0 {
						pads.insert(to, (from, [p[2] as usize, p[4] as usize]));
						continue;
					}
					assert!(p[2..6].iter().all(|&v| v == 0));
					Do::Copy
				}
				Kind::Conv => {
					let s = &m.tensors[o.inputs[1] as usize].shape;
					let (w, depth, n) = (weight(o.inputs[1]), s[1] * s[2] * s[3], s[0]);
					let win = window([s[1], s[2]]);
					let mut packed = vec![Line([0.; P]); n.div_ceil(P) * depth];
					for (i, row) in w.chunks(depth).enumerate() {
						for (k, v) in row.iter().enumerate() {
							packed[i / P * depth + k].0[i % P] = *v;
						}
					}
					let (lo, hi) = act(3);
					Do::Conv {
						win,
						w: packed,
						bias: lines(&weight(o.inputs[2])),
						lo,
						hi,
					}
				}
				Kind::Depthwise => {
					let s = &m.tensors[o.inputs[1] as usize].shape;
					let (w, k, n) = (weight(o.inputs[1]), s[1] * s[2], s[3]);
					let win = window([s[1], s[2]]);
					let mut packed = vec![Line([0.; P]); n.div_ceil(P) * k];
					for (i, row) in w.chunks(n).enumerate() {
						for (c, v) in row.iter().enumerate() {
							packed[c / P * k + i].0[c % P] = *v;
						}
					}
					let (lo, hi) = act(4);
					Do::Depthwise {
						win,
						w: packed,
						bias: lines(&weight(o.inputs[2])),
						lo,
						hi,
					}
				}
				k @ (Kind::Add | Kind::Mul | Kind::Sub | Kind::Div | Kind::SqDiff) => {
					let op = match k {
						Kind::Add => Two::Add,
						Kind::Mul => Two::Mul,
						Kind::Sub => Two::Sub,
						Kind::Div => Two::Div,
						_ => Two::SqDiff,
					};
					let (lo, hi) = if k == Kind::SqDiff {
						(f32::NEG_INFINITY, f32::INFINITY)
					} else {
						act(0)
					};
					Do::Pair { op, lo, hi }
				}
				Kind::Full => {
					let s = &m.tensors[o.inputs[1] as usize].shape;
					let (w, depth, n) = (weight(o.inputs[1]), s[1], s[0]);
					let mut packed = vec![Line([0.; P]); n.div_ceil(P) * depth];
					for (i, row) in w.chunks(depth).enumerate() {
						for (k, v) in row.iter().enumerate() {
							packed[i / P * depth + k].0[i % P] = *v;
						}
					}
					let (lo, hi) = act(0);
					assert_eq!(shape(from).c, depth);
					Do::Conv {
						win: Window {
							k: [1, 1],
							stride: [1, 1],
							before: [0, 0],
						},
						w: packed,
						bias: lines(&weight(o.inputs[2])),
						lo,
						hi,
					}
				}
				Kind::Relu => Do::Each(One::Relu),
				Kind::Neg => Do::Each(One::Neg),
				Kind::Sqrt => Do::Each(One::Sqrt),
				Kind::Rsqrt => Do::Each(One::Rsqrt),
				Kind::Prelu => Do::Prelu(lines(&weight(o.inputs[1]))),
				k @ (Kind::Mean | Kind::Sum) => {
					let rank = m.tensors[from].shape.len() as i32;
					let mut over = [false; 3];
					for a in m.values_i32(o.inputs[1] as usize) {
						over[(3 - rank + if a < 0 { a + rank } else { a }) as usize] = true;
					}
					Do::Reduce {
						over,
						mean: k == Kind::Mean,
					}
				}
				Kind::Transpose => {
					assert_eq!(m.values_i32(o.inputs[1] as usize), [0, 1, 3, 2]);
					Do::Swap
				}
				Kind::Slice => {
					assert!(m.values_i32(o.inputs[1] as usize).iter().all(|&v| v == 0));
					Do::Copy
				}
				Kind::Concat => {
					let r = m.tensors[from].shape.len() as i32;
					let a = m.int(o.opt, 0, 0);
					assert_eq!(if a < 0 { a } else { a - r }, -2);
					assert_eq!(b.h, 1);
					Do::Concat
				}
				Kind::ToSpace => {
					assert_eq!(m.int(o.opt, 0, 0), 2);
					Do::ToSpace
				}
				Kind::MaxPool => {
					let k = [m.int(o.opt, 4, 1) as usize, m.int(o.opt, 3, 1) as usize];
					Do::Pool { win: window(k) }
				}
				Kind::Resize => {
					assert!(m.byte(o.opt, 3, 0) == 1);
					Do::Resize
				}
				Kind::Sigmoid => Do::Each(One::Sigmoid),
				Kind::Reshape => Do::Copy,
				Kind::Dequant | Kind::Densify => unreachable!(),
			};
			let mut all = vec![from];
			if matches!(act, Do::Pair { .. }) {
				all.push(o.inputs[1] as usize);
			}
			if matches!(act, Do::Concat) {
				all = o.inputs.iter().map(|&i| i as usize).collect();
			}
			// 決まった値は、専用の場所へ置いたままにする。
			for &i in &all {
				if !live(i as i32) {
					let s = shape(i);
					fixed
						.entry(i)
						.or_insert_with(|| weight(i as i32).chunks(s.c).flat_map(lines).collect());
				}
			}
			steps.push(Step {
				act,
				a: shape(all[0]),
				all: all.iter().map(|&i| shape(i)).collect(),
				from: all,
				to,
				b,
			});
		}
		// 使い終わった場所を次の層へ回す。
		let mut last: HashMap<usize, usize> = HashMap::new();
		for (i, s) in steps.iter().enumerate() {
			for &f in &s.from {
				last.insert(f, i);
			}
		}
		for &f in fixed.keys() {
			last.insert(f, usize::MAX);
		}
		for &w in want {
			last.insert(w, usize::MAX);
		}
		let mut slots: Vec<Vec<Line>> = vec![];
		let mut free: Vec<usize> = vec![];
		let mut place: HashMap<usize, usize> = HashMap::new();
		for (t, v) in fixed {
			place.insert(t, slots.len());
			slots.push(v);
		}
		let mut take = |n: usize, free: &mut Vec<usize>| {
			let best = free
				.iter()
				.enumerate()
				.min_by_key(|(_, s)| slots[**s].len().abs_diff(n))
				.map(|x| x.0);
			let s = best.map_or_else(
				|| {
					slots.push(vec![]);
					slots.len() - 1
				},
				|i| free.swap_remove(i),
			);
			if slots[s].len() < n {
				slots[s] = vec![Line([0.; P]); n];
			}
			s
		};
		let inp = shape(m.inputs[0]);
		place.insert(m.inputs[0], take(inp.len() / P, &mut free));
		for (i, s) in steps.iter_mut().enumerate() {
			let to = take(s.b.len() / P, &mut free);
			place.insert(s.to, to);
			for (k, t) in s.from.iter().enumerate() {
				if last[t] == i && !s.from[..k].contains(t) {
					free.push(place[t]);
				}
			}
			(s.from, s.to) = (s.from.iter().map(|f| place[f]).collect(), to);
		}
		let widest = steps.iter().map(|s| s.a.s() * (s.a.w + 5) / P).max().unwrap();
		Net {
			steps,
			slots,
			input: (place[&m.inputs[0]], inp),
			outputs: want.iter().map(|w| place[w]).collect(),
			shapes: want.iter().map(|&w| shape(w)).collect(),
			zero: vec![Line([0.; P]); widest],
			level,
		}
	}

	pub fn run(&mut self, input: &[f32]) {
		let (slot, s) = self.input;
		for (d, p) in self.slots[slot].iter_mut().zip(input.chunks_exact(s.c)) {
			d.0[..s.c].copy_from_slice(p);
		}
		for i in 0..self.steps.len() {
			let step = &self.steps[i];
			let to = Out(self.slots[step.to].as_mut_ptr().cast());
			let from = In(head(&self.slots[step.from[0]]));
			unsafe { self.step(step, from, to) }
		}
	}

	unsafe fn step(&self, s: &Step, x: In, y: Out) {
		unsafe {
			let (a, b, level) = (s.a, s.b, self.level);
			let zero = In(head(&self.zero));
			match &s.act {
				Do::Conv { win, w, bias, lo, hi } => {
					let depth = win.k[0] * win.k[1] * a.c;
					let (w, bias) = (In(head(w)), In(head(bias)));
					let (rows, panels) = (b.h * b.w, b.s() / P);
					let point = win.k == [1, 1];
					// 1画素ずつの積和は、画素のまとまりで分ける。
					let tile = 48;
					let one = |n: usize| {
						let (r0, r1) = (n * tile, rows.min((n + 1) * tile));
						let mut patch = [[0f32; P]; 2];
						let mut big: Vec<f32> = vec![];
						let (src, sa) = if point {
							(x.at(r0 * a.s()), a.s())
						} else {
							let need = depth * (r1 - r0);
							if need <= 2 * P {
								patch = [[0.; P]; 2];
							} else {
								big = vec![0.; need];
							}
							let buf = if need <= 2 * P { patch.as_flattened_mut() } else { &mut big[..] };
							for r in r0..r1 {
								for ky in 0..win.k[0] {
									for kx in 0..win.k[1] {
										let (py, px) = (
											(r / b.w * win.stride[0] + ky).wrapping_sub(win.before[0]),
											(r % b.w * win.stride[1] + kx).wrapping_sub(win.before[1]),
										);
										if py < a.h && px < a.w {
											let d = (r - r0) * depth + (ky * win.k[1] + kx) * a.c;
											let src = x.at((py * a.w + px) * a.s());
											if a.c < 16 {
												for i in 0..a.c {
													*buf.get_unchecked_mut(d + i) = *src.add(i);
												}
											} else {
												buf[d..d + a.c].copy_from_slice(std::slice::from_raw_parts(src, a.c));
											}
										}
									}
								}
							}
							(buf.as_ptr(), depth)
						};
						for p in (0..panels).step_by(2) {
							let q = |v: In, n: usize| {
								[
									v.at(p * P * n),
									if p + 1 < panels { v.at((p + 1) * P * n) } else { std::ptr::null() },
								]
							};
							kernel::gemm(
								level,
								Gemm {
									depth,
									a: src,
									sa,
									w: q(w, depth),
									bias: q(bias, 1),
									out: y.at(r0 * b.s() + p * P),
									so: b.s(),
									lo: *lo,
									hi: *hi,
								},
								r1 - r0,
							);
						}
					};
					(0..rows.div_ceil(tile)).for_each(one);
				}
				Do::Depthwise { win, w, bias, lo, hi } => {
					let (w, bias, k) = (In(head(w)), In(head(bias)), win.k[0] * win.k[1]);
					let (sx, cols) = (win.stride[1], win.k[1]);
					// 窓が横にはみ出さない範囲は、まとめて進む。
					let l = win.before[1].div_ceil(sx).min(b.w);
					let e = ((a.w + win.before[1]).saturating_sub(cols) / sx + 1).clamp(l, b.w);
					let row = |r: usize| {
						let mut from = [zero.at(0); 25];
						let mut go = |c: usize, n: usize| {
							for ky in 0..win.k[0] {
								let py = (r * win.stride[0] + ky).wrapping_sub(win.before[0]);
								for kx in 0..cols {
									let px = (c * sx + kx).wrapping_sub(win.before[1]);
									from[ky * cols + kx] = if py < a.h && px < a.w {
										x.at((py * a.w + px) * a.s())
									} else {
										zero.at(0)
									};
								}
							}
							if n == 0 {
								return;
							}
							// 縦にはみ出す行は 0 の面を読む。横へ進んでも 0 のまま。
							kernel::depthwise(
								level,
								k,
								&kernel::Row {
									from: from.as_ptr(),
									n,
									step: sx * a.s(),
									blocks: b.s() / P,
									w: w.at(0),
									bias: bias.at(0),
									out: y.at((r * b.w + c) * b.s()),
									lo: *lo,
									hi: *hi,
								},
							);
						};
						for c in 0..l {
							go(c, 1);
						}
						go(l, e - l);
						for c in e..b.w {
							go(c, 1);
						}
					};
					(0..b.h).for_each(row);
				}
				Do::Pair { op, lo, hi } => {
					let (z, c) = (In(head(&self.slots[s.from[1]])), s.all[1]);
					macro_rules! go {
						($f:expr) => {{
							let f = $f;
							(0..b.h).for_each(|r| {
								let side = |v: In, s: Shape| {
									(
										v.at(if s.h == 1 { 0 } else { r * s.w * s.s() }),
										if s.w == 1 { 0 } else { s.s() },
										s.c == 1 && b.c > 1,
									)
								};
								let ((px, sx, ox), (pz, sz, oz)) = (side(x, a), side(z, c));
								if sx == b.s() && sz == sx && !ox && !oz {
									let n = b.w * b.s();
									let (y, x, z) = (
										std::slice::from_raw_parts_mut(y.at(r * n), n),
										std::slice::from_raw_parts(px, n),
										std::slice::from_raw_parts(pz, n),
									);
									for i in 0..n {
										y[i] = f(x[i], z[i]).max(*lo).min(*hi);
									}
									return;
								}
								for w in 0..b.w {
									let (p, q) = (px.add(w * sx), pz.add(w * sz));
									for k in 0..b.s() / P {
										let line = |p: *const f32, one: bool| if one { [*p; P] } else { *p.add(k * P).cast::<[f32; P]>() };
										let (p, q) = (line(p, ox), line(q, oz));
										*y.at((r * b.w + w) * b.s() + k * P).cast::<[f32; P]>() =
											std::array::from_fn(|i| f(p[i], q[i]).max(*lo).min(*hi));
									}
								}
							});
						}};
					}
					match op {
						Two::Add => go!(|a: f32, b: f32| a + b),
						Two::Sub => go!(|a: f32, b: f32| a - b),
						Two::Mul => go!(|a: f32, b: f32| a * b),
						Two::Div => go!(|a: f32, b: f32| a / b),
						Two::SqDiff => go!(|a: f32, b: f32| (a - b) * (a - b)),
					}
				}
				Do::Prelu(k) => (0..b.h).for_each(|r| {
					for w in 0..b.w {
						for (i, k) in k.iter().enumerate() {
							let d = (r * b.w + w) * b.s() + i * P;
							let v = &*x.at(d).cast::<[f32; P]>();
							*y.at(d).cast::<[f32; P]>() = std::array::from_fn(|i| v[i].max(0.) + v[i].min(0.) * k.0[i]);
						}
					}
				}),
				Do::Each(f) => {
					macro_rules! go {
						($f:expr) => {{
							let f = $f;
							let n = b.w * b.s();
							(0..b.h).for_each(|r| {
								let (y, x) = (
									std::slice::from_raw_parts_mut(y.at(r * n), n),
									std::slice::from_raw_parts(x.at(r * n), n),
								);
								for i in 0..n {
									y[i] = f(x[i]);
								}
							});
						}};
					}
					match f {
						One::Relu => go!(|v: f32| v.max(0.)),
						One::Neg => go!(|v: f32| -v),
						One::Sqrt => go!(|v: f32| v.sqrt()),
						One::Rsqrt => go!(|v: f32| 1. / v.sqrt()),
						One::Sigmoid => go!(|v: f32| 1. / (1. + (-v).exp())),
					}
				}
				Do::Reduce { over, mean } => {
					let n: usize = [a.h, a.w, a.c].iter().zip(over).map(|(n, o)| if *o { *n } else { 1 }).product();
					std::ptr::write_bytes(y.at(0), 0, b.len());
					let at = |h: usize, w: usize| (if over[0] { 0 } else { h * b.w } + if over[1] { 0 } else { w }) * b.s();
					for h in 0..a.h {
						for w in 0..a.w {
							let v = std::slice::from_raw_parts(x.at((h * a.w + w) * a.s()), a.c);
							let o = y.at(at(h, w));
							if over[2] {
								*o += v.iter().sum::<f32>();
							} else {
								let o = std::slice::from_raw_parts_mut(o, a.c);
								for (o, v) in o.iter_mut().zip(v) {
									*o += v;
								}
							}
						}
					}
					if *mean {
						let k = 1. / n as f32;
						for v in std::slice::from_raw_parts_mut(y.at(0), b.len()) {
							*v *= k;
						}
					}
				}
				Do::Swap => {
					for h in 0..a.h {
						for w in 0..a.w {
							for c in 0..a.c {
								*y.at((h * b.w + c) * b.s() + w) = *x.at((h * a.w + w) * a.s() + c);
							}
						}
					}
				}
				Do::Concat => {
					let mut at = 0;
					for (&f, s) in s.from.iter().zip(&s.all) {
						std::ptr::copy_nonoverlapping(head(&self.slots[f]), y.at(at), s.len());
						at += s.len();
					}
				}
				Do::ToSpace => {
					for h in 0..b.h {
						for w in 0..b.w {
							let c = (h % 2 * 2 + w % 2) * b.c;
							std::ptr::copy_nonoverlapping(x.at((h / 2 * a.w + w / 2) * a.s() + c), y.at((h * b.w + w) * b.s()), b.c);
						}
					}
				}
				Do::Pool { win } => {
					for r in 0..b.h {
						for c in 0..b.w {
							for d in 0..b.c {
								let mut v = f32::NEG_INFINITY;
								for ky in 0..win.k[0] {
									for kx in 0..win.k[1] {
										let (py, px) = (
											(r * win.stride[0] + ky).wrapping_sub(win.before[0]),
											(c * win.stride[1] + kx).wrapping_sub(win.before[1]),
										);
										if py < a.h && px < a.w {
											v = v.max(*x.at((py * a.w + px) * a.s() + d));
										}
									}
								}
								*y.at((r * b.w + c) * b.s() + d) = v;
							}
						}
					}
				}
				Do::Resize => {
					let axis = |i: usize, n: usize, m: usize| {
						let v = ((i as f32 + 0.5) * (n as f32 / m as f32) - 0.5).max(0.);
						let l = v as usize;
						(l.min(n - 1), (l + 1).min(n - 1), v - l as f32)
					};
					let s = b.s();
					(0..b.h).for_each(|r| {
						let (t, u, fy) = axis(r, a.h, b.h);
						for c in 0..b.w {
							let (l, m, fx) = axis(c, a.w, b.w);
							let q = |y: usize, x_: usize| &*x.at((y * a.w + x_) * s).cast::<[f32; P]>();
							for k in 0..s / P {
								let o = &mut *y.at((r * b.w + c) * s + k * P).cast::<[f32; P]>();
								let g = |y: usize, x_: usize| &*q(y, x_).as_ptr().add(k * P).cast::<[f32; P]>();
								let (p, q_, v, w) = (g(t, l), g(t, m), g(u, l), g(u, m));
								for i in 0..P {
									let (e, f) = (p[i] + (q_[i] - p[i]) * fx, v[i] + (w[i] - v[i]) * fx);
									o[i] = e + (f - e) * fy;
								}
							}
						}
					});
				}
				Do::Copy => {
					if (a.h, a.w) == (b.h, b.w) || a.h == 1 && b.h == 1 && a.c == b.c && b.w < a.w {
						// 束の数だけが違う。足りない所は 0。
						let n = a.c.min(b.c);
						for i in 0..b.h * b.w {
							let o = y.at(i * b.s());
							std::ptr::copy_nonoverlapping(x.at(i * a.s()), o, n);
							std::ptr::write_bytes(o.add(n), 0, b.s() - n);
						}
					} else {
						assert_eq!(a.h * a.w * a.c, b.h * b.w * b.c);
						let n = a.c.min(b.c);
						assert!(a.c % n == 0 && b.c % n == 0);
						for i in 0..a.h * a.w * a.c / n {
							let at = |s: Shape| i / (s.c / n) * s.s() + i % (s.c / n) * n;
							std::ptr::copy_nonoverlapping(x.at(at(a)), y.at(at(b)), n);
						}
					}
				}
			}
		}
	}

	pub fn output(&self, i: usize) -> Vec<f32> {
		let s = self.shapes[i];
		self.slots[self.outputs[i]]
			.chunks(s.s() / P)
			.take(s.h * s.w)
			.flat_map(|p| p.iter().flat_map(|l| l.0).take(s.c))
			.collect()
	}
}
