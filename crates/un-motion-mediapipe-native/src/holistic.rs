//! 体 → 顔・左手・右手。切り抜き、探す、追い続ける、なめらかにする、までを通して行う。
//! 決まりと数値は MediaPipe の holistic_landmarker と同じ。四角は画素の単位で持つ。
use crate::{Effort, Parts, bundle::model, kernel::Level, net::Net};
use std::f32::consts::{FRAC_PI_2, PI};

pub type P3 = [f32; 3];
#[derive(Clone, Copy)]
pub struct Image<'a> {
	pub rgb: &'a [u8],
	pub w: usize,
	pub h: usize,
	pub stride: usize,
}
#[derive(Clone, Copy, Debug)]
struct Rect {
	x: f32,
	y: f32,
	w: f32,
	h: f32,
	turn: f32,
}

fn wrap(a: f32) -> f32 {
	a - 2. * PI * ((a + PI) / (2. * PI)).floor()
}
/// 2点の向きが `goal` になる回し方。
fn turn(a: P3, b: P3, goal: f32) -> f32 {
	wrap(goal - (-(b[1] - a[1])).atan2(b[0] - a[0]))
}
fn bounds(p: impl Iterator<Item = P3>) -> (f32, f32, f32, f32) {
	p.fold((f32::MAX, f32::MAX, f32::MIN, f32::MIN), |r, p| {
		(r.0.min(p[0]), r.1.min(p[1]), r.2.max(p[0]), r.3.max(p[1]))
	})
}
fn sigmoid(v: f32) -> f32 {
	1. / (1. + (-v).exp())
}

impl Rect {
	/// a を真ん中に、b までの2倍を一辺にした四角。
	fn align(a: P3, b: P3, goal: f32) -> Self {
		let s = (b[0] - a[0]).hypot(b[1] - a[1]) * 2.;
		Rect {
			x: a[0],
			y: a[1],
			w: s,
			h: s,
			turn: turn(a, b, goal),
		}
	}
	fn around(p: impl Iterator<Item = P3>, turn: f32) -> Self {
		let (l, t, r, b) = bounds(p);
		Rect {
			x: (l + r) / 2.,
			y: (t + b) / 2.,
			w: r - l,
			h: b - t,
			turn,
		}
	}
	fn grow(self, k: f32, up: f32) -> Self {
		let (s, c) = self.turn.sin_cos();
		let v = -self.h * up;
		let long = self.w.max(self.h) * k;
		Rect {
			x: self.x - v * s,
			y: self.y + v * c,
			w: long,
			h: long,
			turn: self.turn,
		}
	}
	/// 点が1か所に集まると大きさが 0 に、計算が壊れると NaN になる。
	fn usable(&self) -> bool {
		self.w > 0. && self.h > 0.
	}
	/// 四角の中の 0..1 を画像の画素へ。
	fn place(&self, x: f32, y: f32) -> (f32, f32) {
		let ((s, c), x, y) = (self.turn.sin_cos(), (x - 0.5) * self.w, (y - 0.5) * self.h);
		(c * x - s * y + self.x, s * x + c * y + self.y)
	}
	/// `self`(新しく探した範囲)に対して、前の範囲 `old` と前の点 `p` を使い続けてよいか。
	fn keeps(&self, old: &Rect, p: &[P3], [deg, shift, scale, margin]: [f32; 4]) -> bool {
		let (s, c) = (-self.turn).sin_cos();
		let spin = |x: f32, y: f32| (x * c - y * s, x * s + y * c);
		let ((x, y), (ox, oy)) = (spin(self.x, self.y), spin(old.x, old.y));
		let (hw, hh) = (self.w * (1. + margin) / 2., self.h * (1. + margin) / 2.);
		wrap(old.turn - self.turn).abs() <= deg.to_radians()
			&& (ox - x).abs() <= self.w * shift
			&& (oy - y).abs() <= self.h * shift
			&& (old.w - self.w).abs() <= self.w * scale
			&& (old.h - self.h).abs() <= self.h * scale
			&& p.iter().all(|p| {
				let (px, py) = spin(p[0], p[1]);
				(px - x).abs() < hw && (py - y).abs() < hh
			})
	}
}

/// 1つのモデルと、その入力。
struct Eye {
	net: Net,
	size: usize,
	signed: bool,
	x: Vec<f32>,
}
impl Eye {
	fn new(name: &str, want: &[usize], signed: bool, level: Level) -> Self {
		let m = model(name);
		let shape = &m.tensors[m.inputs[0]].shape;
		let want = if want.is_empty() { m.outputs.clone() } else { want.to_vec() };
		Eye {
			net: Net::new(&m, &want, level),
			size: shape[1],
			signed,
			x: vec![0.; shape.iter().product()],
		}
	}
	/// 回した四角を切り抜いて読ませる。出す画素の真ん中が指す所を、まわりの4画素から混ぜる(MediaPipe の切り抜きと同じ)。
	fn look(&mut self, m: Image, r: &Rect, edge: bool) {
		let n = self.size;
		// 座標は 1/256 画素。混ぜた値は 1/65536 刻みのまま小数にする。
		let (s, c) = (r.turn as f64).sin_cos();
		let (w, h) = (r.w as f64, r.h as f64);
		let k = 256. / n as f64;
		let (ux, uy, vx, vy) = (c * w * k, s * w * k, -s * h * k, c * h * k);
		let mid = (1. - n as f64) / 2.;
		let (x0, y0) = (r.x as f64 * 256. + (ux + vx) * mid, r.y as f64 * 256. + (uy + vy) * mid);
		let (gain, base) = if self.signed {
			(1. / 127.5 / 65536., -1.)
		} else {
			(1. / 255. / 65536., 0.)
		};
		let (iw, ih) = (m.w as i32, m.h as i32);
		for (j, line) in self.x.chunks_exact_mut(n * 3).enumerate() {
			let (sx, sy) = (x0 + vx * j as f64, y0 + vy * j as f64);
			for (i, out) in line.as_chunks_mut::<3>().0.iter_mut().enumerate() {
				let (px, py) = ((sx + ux * i as f64 + 0.5).floor() as i32, (sy + uy * i as f64 + 0.5).floor() as i32);
				let (x, y, fx, fy) = (px >> 8, py >> 8, px & 255, py & 255);
				let g = [(256 - fx) * (256 - fy), fx * (256 - fy), (256 - fx) * fy, fx * fy];
				let v: [i32; 3] = if x >= 0 && y >= 0 && x + 1 < iw && y + 1 < ih {
					let o = y as usize * m.stride + x as usize * 3;
					let (a, b) = (&m.rgb[o..o + 6], &m.rgb[o + m.stride..][..6]);
					std::array::from_fn(|q| a[q] as i32 * g[0] + a[q + 3] as i32 * g[1] + b[q] as i32 * g[2] + b[q + 3] as i32 * g[3])
				} else {
					let at = |x: i32, y: i32, q: usize| {
						if edge || (x >= 0 && y >= 0 && x < iw && y < ih) {
							m.rgb[y.clamp(0, ih - 1) as usize * m.stride + x.clamp(0, iw - 1) as usize * 3 + q] as i32
						} else {
							0
						}
					};
					std::array::from_fn(|q| {
						at(x, y, q) * g[0] + at(x + 1, y, q) * g[1] + at(x, y + 1, q) * g[2] + at(x + 1, y + 1, q) * g[3]
					})
				};
				*out = v.map(|v| v as f32 * gain + base);
			}
		}
		self.net.run(&self.x);
	}
}

/// 探す側。一番確かな1つに、重なる候補を重みつきで混ぜ、目印の点を返す。
struct Finder {
	eye: Eye,
	anchors: Vec<(f32, f32)>,
	width: usize,
}
impl Finder {
	fn new(name: &str, cells: &[(usize, usize)], width: usize, level: Level) -> Self {
		let mut anchors = vec![];
		for &(n, each) in cells {
			for y in 0..n {
				for x in 0..n {
					for _ in 0..each {
						anchors.push(((x as f32 + 0.5) / n as f32, (y as f32 + 0.5) / n as f32));
					}
				}
			}
		}
		Finder {
			eye: Eye::new(name, &[], true, level),
			anchors,
			width,
		}
	}
	fn find(&mut self, m: Image, r: &Rect) -> Option<Vec<P3>> {
		let side = r.w.max(r.h);
		let r = Rect { w: side, h: side, ..*r };
		self.eye.look(m, &r, false);
		let (raw, score, k) = (self.eye.net.output(0), self.eye.net.output(1), self.eye.size as f32);
		let boxed = |i: usize| {
			let (b, a) = (&raw[i * self.width..][..4], self.anchors[i]);
			let (x, y, w, h) = (b[0] / k + a.0, b[1] / k + a.1, b[2] / k, b[3] / k);
			[x - w / 2., y - h / 2., x + w / 2., y + h / 2.]
		};
		let seen: Vec<_> = (0..self.anchors.len())
			.map(|i| (i, sigmoid(score[i].clamp(-100., 100.))))
			.filter(|v| v.1 >= 0.5)
			.map(|(i, s)| (s, i, boxed(i)))
			.filter(|v| v.2[2] >= v.2[0] && v.2[3] >= v.2[1])
			.collect();
		let best = seen.iter().max_by(|a, b| a.0.total_cmp(&b.0))?.2;
		let area = |b: &[f32; 4]| (b[2] - b[0]) * (b[3] - b[1]);
		let mut p = vec![[0f32; 3]; (self.width - 4) / 2];
		let mut all = 0.;
		for (s, i, b) in &seen {
			let both = (b[2].min(best[2]) - b[0].max(best[0])).max(0.) * (b[3].min(best[3]) - b[1].max(best[1])).max(0.);
			if both <= 0.3 * (area(b) + area(&best) - both) {
				continue;
			}
			all += s;
			for (j, p) in p.iter_mut().enumerate() {
				let v = &raw[i * self.width + 4 + j * 2..];
				p[0] += s * (v[0] / k + self.anchors[*i].0);
				p[1] += s * (v[1] / k + self.anchors[*i].1);
			}
		}
		Some(
			p.iter()
				.map(|p| {
					let (x, y) = r.place(p[0] / all, p[1] / all);
					[x, y, 0.]
				})
				.collect(),
		)
	}
}

/// 1つの値をなめらかにする(1€ フィルター)。
#[derive(Clone, Copy, Default)]
struct Euro {
	raw: f32,
	x: f32,
	dx: f32,
	on: bool,
}
struct Smooth {
	cut: f64,
	beta: f64,
	at: i64,
	hz: f64,
	v: Vec<Euro>,
}
impl Smooth {
	fn new(cut: f64, beta: f64) -> Self {
		Smooth {
			cut,
			beta,
			at: -1,
			hz: 30.,
			v: vec![],
		}
	}
	fn clear(&mut self) {
		self.v.clear();
		self.at = -1;
		self.hz = 30.;
	}
	fn apply(&mut self, us: i64, scale: f32, p: &mut [P3]) {
		self.v.resize(p.len() * 3, Euro::default());
		if self.at > 0 && us > self.at {
			self.hz = 1e6 / (us - self.at) as f64;
		}
		self.at = us;
		let alpha = |cut: f64| {
			let te = 1. / self.hz;
			let tau = 1. / (2. * std::f64::consts::PI * cut);
			(1. / (1. + tau / te)) as f32 as f64
		};
		let k = 1. / scale;
		for (v, e) in p.as_flattened_mut().iter_mut().zip(&mut self.v) {
			let d = if e.on {
				((*v as f64 - e.raw as f64) * k as f64 * self.hz) as f32
			} else {
				0.
			};
			let mix = |a: f64, new: f32, old: f32| (a * new as f64 + (1. - a) * old as f64) as f32;
			e.dx = if e.on { mix(alpha(1.), d, e.dx) } else { d };
			e.x = if e.on {
				mix(alpha(self.cut + self.beta * (e.dx as f64).abs()), *v, e.x)
			} else {
				*v
			};
			e.raw = *v;
			e.on = true;
			*v = e.x;
		}
	}
}

pub struct Body {
	find: Finder,
	eye: Eye,
	roi: Option<Rect>,
	aux: Smooth,
	near: Smooth,
	far: Smooth,
	sure: Vec<f32>,
}
#[derive(Default)]
pub struct BodyOut {
	us: i64,
	pub p: Vec<P3>,
	pub world: Vec<P3>,
	pub sure: Vec<f32>,
	pub seen: Vec<f32>,
}
impl Body {
	pub fn run(&mut self, m: Image, us: i64) -> Option<BodyOut> {
		let roi = self
			.roi
			.take()
			.or_else(|| {
				let p = self.find.find(
					m,
					&Rect {
						x: m.w as f32 / 2.,
						y: m.h as f32 / 2.,
						w: m.w as f32,
						h: m.h as f32,
						turn: 0.,
					},
				)?;
				Some(Rect::align(p[0], p[1], FRAC_PI_2).grow(1.25, 0.))
			})
			.filter(Rect::usable);
		let out = roi.and_then(|r| {
			self.eye.look(m, &r, true);
			(self.eye.net.output(1)[0] > 0.5).then_some(r)
		});
		let Some(r) = out else {
			self.aux.clear();
			self.near.clear();
			self.far.clear();
			self.sure.clear();
			return None;
		};
		let (raw, heat, world) = (self.eye.net.output(0), self.eye.net.output(3), self.eye.net.output(2));
		let mut p: Vec<P3> = (0..35)
			.map(|i| {
				let v = &raw[i * 5..];
				let (mut x, mut y) = (v[0] / 256., v[1] / 256.);
				let (cx, cy) = ((x * 64.) as i32, (y * 64.) as i32);
				// 点の近くの熱の分布で、位置を細かく直す。
				if (0..64).contains(&cx) && (0..64).contains(&cy) {
					let (mut sum, mut sx, mut sy, mut top) = (0f32, 0f32, 0f32, 0f32);
					for q in (cy - 3).max(0)..(cy + 4).min(64) {
						for o in (cx - 3).max(0)..(cx + 4).min(64) {
							let c = sigmoid(heat[(q as usize * 64 + o as usize) * 39 + i]);
							sum += c;
							top = top.max(c);
							sx += o as f32 * c;
							sy += q as f32 * c;
						}
					}
					if top >= 0.5 && sum > 0. {
						x = sx / 64. / sum;
						y = sy / 64. / sum;
					}
				}
				let (x, y) = r.place(x, y);
				[x, y, v[2] / 256. * r.w]
			})
			.collect();
		let scale = Rect::align(p[33], p[34], FRAC_PI_2).w;
		let mut aux = p.split_off(33);
		self.aux.apply(us, scale, &mut aux);
		self.roi = Some(Rect::align(aux[0], aux[1], FRAC_PI_2).grow(1.25, 0.));
		let now = |i: usize| sigmoid(raw[i * 5 + 3]);
		if self.sure.is_empty() {
			self.sure = (0..33).map(now).collect()
		} else {
			for (i, s) in self.sure.iter_mut().enumerate() {
				*s = (0.1f32 as f64 * now(i) as f64 + (1. - 0.1f32 as f64) * *s as f64) as f32;
			}
		}
		self.near.apply(us, scale, &mut p);
		let (s, c) = r.turn.sin_cos();
		let mut world: Vec<P3> = world.as_chunks::<3>().0[..33]
			.iter()
			.map(|v| [c * v[0] - s * v[1], s * v[0] + c * v[1], v[2]])
			.collect();
		self.far.apply(us, 1., &mut world);
		Some(BodyOut {
			us,
			p,
			world,
			sure: self.sure.clone(),
			seen: (0..33).map(|i| sigmoid(raw[i * 5 + 4])).collect(),
		})
	}
}

/// 画像の一部を、升目ごとの明るさにした物。絵が変わったかを見分ける。
struct Glance {
	/// 左、上、右、下の画素。
	area: [usize; 4],
	cells: [f32; Self::N * Self::N],
}
impl Glance {
	const N: usize = 12;
	/// 変わったとみなす明るさの差(0..255)。
	const CHANGE: f32 = 4.;

	fn new(m: Image, r: &Rect) -> Self {
		let (s, c) = r.turn.sin_cos();
		let (w, h) = ((r.w * c.abs() + r.h * s.abs()) / 2., (r.w * s.abs() + r.h * c.abs()) / 2.);
		let area = [
			(r.x - w).clamp(0., m.w as f32) as usize,
			(r.y - h).clamp(0., m.h as f32) as usize,
			(r.x + w).clamp(0., m.w as f32) as usize,
			(r.y + h).clamp(0., m.h as f32) as usize,
		];
		Self {
			area,
			cells: Self::measure(m, area),
		}
	}
	fn measure(m: Image, [l, t, r, b]: [usize; 4]) -> [f32; Self::N * Self::N] {
		let cut = |a: usize, b: usize, i: usize| a + (b - a) * i / Self::N;
		std::array::from_fn(|i| {
			let (x, y) = (i % Self::N, i / Self::N);
			let (x0, x1) = (cut(l, r, x) * 3, cut(l, r, x + 1) * 3);
			let (y0, y1) = (cut(t, b, y), cut(t, b, y + 1));
			let sum: u32 = (y0..y1)
				.map(|y| m.rgb[y * m.stride..][x0..x1].iter().map(|&v| u32::from(v)).sum::<u32>())
				.sum();
			sum as f32 / ((x1 - x0) * (y1 - y0)).max(1) as f32
		})
	}
	fn unchanged(&self, m: Image) -> bool {
		let now = Self::measure(m, self.area);
		// 照明のちらつきは全体が同じだけ動くので、差し引く。
		let shift = now.iter().zip(&self.cells).map(|(a, b)| a - b).sum::<f32>() / now.len() as f32;
		shift.abs() < Self::CHANGE && now.iter().zip(&self.cells).all(|(a, b)| (a - b - shift).abs() < Self::CHANGE)
	}
}

/// 前に手を読んだ時の事。
struct Read {
	us: i64,
	guess: Rect,
	glance: Glance,
	/// 手首からの、メートルの位置。手が無ければ `None`。
	far: Option<Vec<P3>>,
}
impl Read {
	/// 絵が同じでも、これより古い答えは使わない。
	const KEEP_US: i64 = 200_000;

	fn holds(&self, m: Image, us: i64, guess: &Rect) -> bool {
		let near = self.guess.w * 0.15;
		us - self.us < Self::KEEP_US
			&& (guess.x - self.guess.x).hypot(guess.y - self.guess.y) < near
			&& (guess.w - self.guess.w).abs() < near
			&& self.glance.unchanged(m)
	}
}

struct Hand {
	narrow: Eye,
	eye: Eye,
	/// 前の点。次に切り抜く場所を決める。
	old: Option<Vec<P3>>,
	at: [usize; 3],
	reuse: bool,
	last: Option<Read>,
}
impl Hand {
	/// 画像の中の点と、腰の真ん中からのメートルの点。
	fn run(&mut self, m: Image, b: Option<&BodyOut>) -> Option<(Vec<P3>, Vec<P3>)> {
		let Some((b, guess)) = b
			.filter(|b| b.sure[self.at[0]] > 0.1)
			.map(|b| (b, self.guess(b)))
			.filter(|v| v.1.usable())
		else {
			(self.old, self.last) = (None, None);
			return None;
		};
		if !self.last.as_ref().is_some_and(|l| self.reuse && l.holds(m, b.us, &guess)) {
			let found = self.read(m, &guess);
			let (r, far) = found.map_or((guess, None), |(r, far)| (r, Some(far)));
			self.last = Some(Read {
				us: b.us,
				guess,
				glance: Glance::new(m, &r),
				far,
			});
		}
		let far = self.last.as_ref()?.far.as_ref()?;
		let root: P3 = std::array::from_fn(|i| b.world[self.at[0]][i] - far[0][i]);
		let far = far.iter().map(|v| std::array::from_fn(|i| v[i] + root[i])).collect();
		Some((self.old.clone()?, far))
	}
	/// 体の点から見た、手のありそうな場所。
	fn guess(&self, b: &BodyOut) -> Rect {
		let [wrist, pinky, index] = self.at.map(|i| b.p[i]);
		let mid = [(2. * index[0] + pinky[0]) / 3., (2. * index[1] + pinky[1]) / 3., 0.];
		let s = (mid[0] - wrist[0]).hypot(mid[1] - wrist[1]) * 2.;
		Rect {
			x: mid[0],
			y: mid[1],
			w: s,
			h: s,
			turn: turn(wrist, mid, FRAC_PI_2),
		}
		.grow(2.7, 0.1)
	}
	fn read(&mut self, m: Image, guess: &Rect) -> Option<(Rect, Vec<P3>)> {
		let old = self.old.take();
		self.narrow.look(m, guess, true);
		let v = self.narrow.net.output(0);
		let put = |x: f32, y: f32| {
			let (x, y) = guess.place(x / 256., y / 256.);
			[x, y, 0.]
		};
		let fresh = Rect::align(put(v[0], v[1]), put(v[2], v[3]), -FRAC_PI_2).grow(1., 0.1);
		let r = old
			.map(|p| (hand_rect(&p).grow(2., 0.1), p))
			.filter(|(r, p)| fresh.keeps(r, p, [40., 0.2, 0.4, -0.1]))
			.map_or(fresh, |v| v.0);
		if !r.usable() {
			return None;
		}
		self.eye.look(m, &r, true);
		if self.eye.net.output(1)[0] <= 0.5 {
			return None;
		}
		let (raw, far) = (self.eye.net.output(0), self.eye.net.output(3));
		let p: Vec<P3> = raw
			.as_chunks::<3>()
			.0
			.iter()
			.map(|v| {
				let (x, y) = r.place(v[0] / 224., v[1] / 224.);
				[x, y, v[2] / 224. / 0.4 * r.w]
			})
			.collect();
		let (s, c) = r.turn.sin_cos();
		let far: Vec<P3> = far
			.as_chunks::<3>()
			.0
			.iter()
			.map(|v| [c * v[0] - s * v[1], s * v[0] + c * v[1], v[2]])
			.collect();
		self.old = Some(p);
		Some((r, far))
	}
}
/// 指先を除いた点を、手首から中指の付け根の向きへ立てて囲む。
fn hand_rect(p: &[P3]) -> Rect {
	let q = [0, 1, 2, 3, 5, 6, 9, 10, 13, 14, 17, 18].map(|i: usize| p[i]);
	let mid: P3 = std::array::from_fn(|i| ((q[4][i] + q[8][i]) / 2. + q[6][i]) / 2.);
	let t = turn(q[0], mid, FRAC_PI_2);
	let (s, c) = t.sin_cos();
	let b = Rect::around(q.iter().map(|p| [p[0] * c + p[1] * s, -p[0] * s + p[1] * c, 0.]), t);
	Rect {
		x: b.x * c - b.y * s,
		y: b.x * s + b.y * c,
		..b
	}
}

struct Face {
	find: Finder,
	eye: Eye,
	mood: Net,
	old: Option<Vec<P3>>,
}
impl Face {
	fn run(&mut self, m: Image, b: Option<&BodyOut>) -> Option<(Vec<P3>, Vec<f32>)> {
		let old = self.old.take();
		let q = &b?.p[..11];
		let guess = Rect::around(q.iter().copied(), turn(q[5], q[2], 0.)).grow(3., 0.);
		if !guess.usable() {
			return None;
		}
		let k = self.find.find(m, &guess)?;
		let fresh = Rect::around(k.iter().copied(), turn(k[0], k[1], 0.)).grow(2., 0.);
		let r = old
			.map(|p| {
				let r = Rect::around(p.iter().copied(), turn(p[33], p[263], 0.));
				(
					Rect {
						w: r.w * 1.5,
						h: r.h * 1.5,
						..r
					},
					p,
				)
			})
			.filter(|(r, p)| fresh.keeps(r, p, [15., 0.1, 0.3, -0.2]))
			.map_or(fresh, |v| v.0);
		if !r.usable() {
			return None;
		}
		self.eye.look(m, &r, true);
		if sigmoid(self.eye.net.output(1)[0]) <= 0.5 {
			return None;
		}
		let (s, c) = r.turn.sin_cos();
		let deep = r.w * c.hypot(s * m.w as f32 / m.h as f32);
		let p: Vec<P3> = self
			.eye
			.net
			.output(0)
			.as_chunks::<3>()
			.0
			.iter()
			.map(|v| {
				let (x, y) = r.place(v[0] / 192., v[1] / 192.);
				[x, y, v[2] / 192. * deep]
			})
			.collect();
		let x: Vec<f32> = MOOD.iter().flat_map(|&i| [p[i][0], p[i][1]]).collect();
		self.mood.run(&x);
		self.old = Some(p.clone());
		Some((p, self.mood.output(0)))
	}
}
#[rustfmt::skip]
const MOOD: [usize; 146] = [0, 1, 4, 5, 6, 7, 8, 10, 13, 14, 17, 21, 33, 37, 39, 40, 46, 52, 53, 54, 55, 58, 61, 63, 65, 66, 67, 70, 78, 80, 81, 82, 84, 87, 88, 91, 93, 95, 103, 105, 107, 109, 127, 132, 133, 136, 144, 145, 146, 148, 149, 150, 152, 153, 154, 155, 157, 158, 159, 160, 161, 162, 163, 168, 172, 173, 176, 178, 181, 185, 191, 195, 197, 234, 246, 249, 251, 263, 267, 269, 270, 276, 282, 283, 284, 285, 288, 291, 293, 295, 296, 297, 300, 308, 310, 311, 312, 314, 317, 318, 321, 323, 324, 332, 334, 336, 338, 356, 361, 362, 365, 373, 374, 375, 377, 378, 379, 380, 381, 382, 384, 385, 386, 387, 388, 389, 390, 397, 398, 400, 402, 405, 409, 415, 454, 466, 468, 469, 470, 471, 472, 473, 474, 475, 476, 477];

/// 顔と両手。体の結果から場所を決めるので、体のあとに読む。
pub struct Details {
	face: Option<Face>,
	hands: Option<[Hand; 2]>,
	together: bool,
}
#[derive(Default)]
pub struct Found {
	pub face: Option<(Vec<P3>, Vec<f32>)>,
	pub hands: [Option<(Vec<P3>, Vec<P3>)>; 2],
}
impl Body {
	pub fn new(level: Level) -> Self {
		Body {
			find: Finder::new("pose_detector", &[(28, 2), (14, 2), (7, 6)], 12, level),
			eye: Eye::new("pose_landmarks_detector", &[310, 315, 312, 283], false, level),
			roi: None,
			aux: Smooth::new(0.01, 10.),
			near: Smooth::new(0.05f32 as f64, 80.),
			far: Smooth::new(0.1f32 as f64, 40.),
			sure: vec![],
		}
	}
}
impl Details {
	pub fn new(parts: Parts, effort: Effort, level: Level) -> Self {
		let hand = |at| Hand {
			narrow: Eye::new("hand_roi_refinement", &[], false, level),
			eye: Eye::new("hand_landmarks_detector", &[], false, level),
			old: None,
			at,
			reuse: effort.reuse_still_hands,
			last: None,
		};
		Details {
			face: parts.face.then(|| {
				let mood = model("face_blendshapes");
				Face {
					find: Finder::new("face_detector", &[(16, 2), (8, 6)], 16, level),
					eye: Eye::new("face_landmarks_detector", &[], false, level),
					mood: Net::new(&mood, &mood.outputs, level),
					old: None,
				}
			}),
			hands: parts.hands.then(|| [hand([15, 17, 19]), hand([16, 18, 20])]),
			together: effort.together,
		}
	}
	pub fn run(&mut self, m: Image, b: Option<&BodyOut>) -> Found {
		let look = |f: &mut Option<Face>| f.as_mut().and_then(|f| f.run(m, b));
		let (face, hands) = match &mut self.hands {
			None => (look(&mut self.face), [None, None]),
			Some([left, right]) if self.together && b.is_some() => std::thread::scope(|s| {
				let l = s.spawn(|| left.run(m, b));
				let f = self.face.is_some().then(|| s.spawn(|| look(&mut self.face)));
				let r = right.run(m, b);
				(f.and_then(|f| f.join().unwrap()), [l.join().unwrap(), r])
			}),
			Some([left, right]) => (look(&mut self.face), [left.run(m, b), right.run(m, b)]),
		};
		Found { face, hands }
	}
}
