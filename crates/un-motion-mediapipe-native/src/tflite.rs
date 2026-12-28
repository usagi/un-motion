//! TFLite の読み手。プログラムに入れたモデルだけを読むので、形の違いは作り手の誤りとして止める。
pub struct Tensor {
	pub shape: Vec<usize>,
	pub kind: i8,
	pub data: (usize, usize),
	sparse: usize,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
	Add,
	Conv,
	Depthwise,
	Dequant,
	Sigmoid,
	MaxPool,
	Reshape,
	Resize,
	Pad,
	Densify,
	Concat,
	ToSpace,
	Full,
	Relu,
	Prelu,
	Mul,
	Sub,
	Div,
	SqDiff,
	Mean,
	Sum,
	Sqrt,
	Rsqrt,
	Neg,
	Transpose,
	Slice,
}
pub struct Op {
	pub kind: Kind,
	pub inputs: Vec<i32>,
	pub outputs: Vec<usize>,
	pub opt: usize,
}
pub struct Model {
	b: &'static [u8],
	pub tensors: Vec<Tensor>,
	pub ops: Vec<Op>,
	pub inputs: Vec<usize>,
	pub outputs: Vec<usize>,
}

impl Model {
	fn u32(&self, o: usize) -> usize {
		u32::from_le_bytes(self.b[o..o + 4].try_into().unwrap()) as usize
	}
	fn i32(&self, o: usize) -> i32 {
		self.u32(o) as u32 as i32
	}
	fn u16(&self, o: usize) -> usize {
		u16::from_le_bytes(self.b[o..o + 2].try_into().unwrap()) as usize
	}
	fn ind(&self, o: usize) -> usize {
		o + self.u32(o)
	}
	fn field(&self, t: usize, i: usize) -> Option<usize> {
		let v = (t as i64 - self.i32(t) as i64) as usize;
		let o = 4 + 2 * i;
		(o < self.u16(v)).then(|| self.u16(v + o)).filter(|&x| x != 0).map(|x| t + x)
	}
	fn vec(&self, t: usize, i: usize) -> (usize, usize) {
		self.field(t, i).map_or((0, 0), |p| {
			let p = self.ind(p);
			(self.u32(p), p + 4)
		})
	}
	fn ints(&self, t: usize, i: usize) -> Vec<i32> {
		let (n, p) = self.vec(t, i);
		(0..n).map(|j| self.i32(p + 4 * j)).collect()
	}
	fn tables(&self, t: usize, i: usize) -> Vec<usize> {
		let (n, p) = self.vec(t, i);
		(0..n).map(|j| self.ind(p + 4 * j)).collect()
	}
	pub fn byte(&self, t: usize, i: usize, d: i8) -> i8 {
		if t == 0 {
			return d;
		}
		self.field(t, i).map_or(d, |p| self.b[p] as i8)
	}
	pub fn int(&self, t: usize, i: usize, d: i32) -> i32 {
		if t == 0 {
			return d;
		}
		self.field(t, i).map_or(d, |p| self.i32(p))
	}

	pub fn parse(b: &'static [u8]) -> Self {
		assert_eq!(&b[4..8], b"TFL3");
		let mut m = Model {
			b,
			tensors: vec![],
			ops: vec![],
			inputs: vec![],
			outputs: vec![],
		};
		let r = m.ind(0);
		let codes: Vec<i32> = m
			.tables(r, 1)
			.into_iter()
			.map(|t| (m.byte(t, 0, 0) as i32).max(m.int(t, 3, 0)))
			.collect();
		let g = m.tables(r, 2)[0];
		let bufs = m.tables(r, 4);
		m.tensors = m
			.tables(g, 0)
			.into_iter()
			.map(|t| Tensor {
				shape: m.ints(t, 0).into_iter().map(|v| v as usize).collect(),
				kind: m.byte(t, 1, 0),
				data: m.vec(bufs[m.int(t, 2, 0) as usize], 0),
				sparse: m.field(t, 6).map_or(0, |p| m.ind(p)),
			})
			.collect();
		let us = |v: Vec<i32>| v.into_iter().map(|v| v as usize).collect::<Vec<_>>();
		(m.inputs, m.outputs) = (us(m.ints(g, 1)), us(m.ints(g, 2)));
		m.ops = m
			.tables(g, 3)
			.into_iter()
			.map(|t| Op {
				kind: match codes[m.int(t, 0, 0) as usize] {
					0 => Kind::Add,
					3 => Kind::Conv,
					4 => Kind::Depthwise,
					6 => Kind::Dequant,
					14 => Kind::Sigmoid,
					17 => Kind::MaxPool,
					22 => Kind::Reshape,
					23 => Kind::Resize,
					34 => Kind::Pad,
					2 => Kind::Concat,
					5 => Kind::ToSpace,
					9 => Kind::Full,
					18 => Kind::Mul,
					19 => Kind::Relu,
					39 => Kind::Transpose,
					40 => Kind::Mean,
					41 => Kind::Sub,
					42 => Kind::Div,
					45 => Kind::Slice,
					54 => Kind::Prelu,
					59 => Kind::Neg,
					74 => Kind::Sum,
					75 => Kind::Sqrt,
					76 => Kind::Rsqrt,
					99 => Kind::SqDiff,
					124 => Kind::Densify,
					c => panic!("layer {c}"),
				},
				inputs: m.ints(t, 1),
				outputs: us(m.ints(t, 2)),
				opt: m.field(t, 4).map_or(0, |p| m.ind(p)),
			})
			.collect();
		m
	}
	pub fn values_i32(&self, i: usize) -> Vec<i32> {
		let (n, p) = self.tensors[i].data;
		(0..n / 4).map(|j| self.i32(p + 4 * j)).collect()
	}
	/// 間引いて保存された重みを、元の形へ戻す。
	pub fn dense(&self, i: usize) -> Vec<f32> {
		let (t, v) = (&self.tensors[i], self.values(i));
		let (order, blocks, dims) = (self.ints(t.sparse, 0), self.ints(t.sparse, 1), self.tables(t.sparse, 2));
		let rank = t.shape.len();
		let index = |d: usize, kind: usize, at: usize| -> Vec<usize> {
			let u = self.ind(self.field(d, at).unwrap());
			let (n, p) = self.vec(u, 0);
			(0..n)
				.map(|j| match self.byte(d, kind, 0) {
					1 => self.u32(p + 4 * j),
					2 => self.u16(p + 2 * j),
					3 => self.b[p + j] as usize,
					k => panic!("index type {k}"),
				})
				.collect()
		};
		let levels: Vec<_> = dims
			.iter()
			.map(|&d| {
				if self.byte(d, 0, 0) == 0 {
					(self.int(d, 1, 0) as usize, vec![], vec![])
				} else {
					(0, index(d, 2, 3), index(d, 4, 5))
				}
			})
			.collect();
		// 段ごとに、今までの位置の並びを広げる。
		let mut at: Vec<Vec<usize>> = vec![vec![]];
		for (n, seg, idx) in &levels {
			let mut next = vec![];
			for (k, p) in at.iter().enumerate() {
				let mut push = |x| {
					let mut q = p.clone();
					q.push(x);
					next.push(q);
				};
				if seg.is_empty() {
					(0..*n).for_each(&mut push)
				} else {
					idx[seg[k]..seg[k + 1]].iter().for_each(|&x| push(x))
				}
			}
			at = next;
		}
		assert_eq!(at.len(), v.len());
		let mut out = vec![0.; t.shape.iter().product()];
		for (p, v) in at.iter().zip(v) {
			let mut x = vec![0; rank];
			for (l, &o) in order.iter().enumerate() {
				let o = o as usize;
				if o < rank {
					x[o] += p[l];
				} else {
					let d = blocks[o - rank] as usize;
					x[d] = x[d] * levels[l].0 + p[l];
				}
			}
			out[x.iter().zip(&t.shape).fold(0, |s, (x, n)| s * n + x)] = v;
		}
		out
	}
	/// 重み。16ビットなら 32 ビットへ戻す。
	pub fn values(&self, i: usize) -> Vec<f32> {
		let (n, p) = self.tensors[i].data;
		match self.tensors[i].kind {
			0 => (0..n / 4).map(|j| f32::from_bits(self.u32(p + 4 * j) as u32)).collect(),
			1 => (0..n / 2).map(|j| half(self.u16(p + 2 * j) as u32)).collect(),
			k => panic!("weights of type {k}"),
		}
	}
}
fn half(h: u32) -> f32 {
	let (s, e, m) = ((h >> 15) << 31, (h >> 10) & 31, h & 1023);
	match e {
		0 => f32::from_bits(s | ((m as f32) * 2f32.powi(-24)).to_bits()),
		31 => f32::from_bits(s | 0x7f80_0000 | (m << 13)),
		_ => f32::from_bits(s | ((e + 112) << 23) | (m << 13)),
	}
}
