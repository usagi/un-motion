//! 積和の核。`P` = 16 本ずつ束ねた出力。使える命令で3段に分け、起動した時に一番速い物を選ぶ。
pub const P: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
	#[cfg(target_arch = "x86_64")]
	Avx512,
	#[cfg(target_arch = "x86_64")]
	Avx2,
	/// 特別な命令を使わない。どの CPU でも動く。
	Plain,
}

impl Level {
	/// この CPU で使える物を、速い順に返す。
	pub fn usable() -> Vec<Self> {
		let mut all = vec![];
		#[cfg(target_arch = "x86_64")]
		{
			if is_x86_feature_detected!("avx512f") {
				all.push(Self::Avx512);
			}
			if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
				all.push(Self::Avx2);
			}
		}
		all.push(Self::Plain);
		all
	}
}

/// 1画素ごとに `depth` 個の入力と、束2つ(32本)の重みを掛けて足す。
pub struct Gemm {
	pub depth: usize,
	pub a: *const f32,
	pub sa: usize,
	pub w: [*const f32; 2],
	pub bias: [*const f32; 2],
	pub out: *mut f32,
	pub so: usize,
	pub lo: f32,
	pub hi: f32,
}

/// 横に並ぶ `n` 画素。`from` は最初の窓の各点、`step` は1画素進む時の動き。
pub struct Row {
	pub from: *const *const f32,
	pub n: usize,
	pub step: usize,
	pub blocks: usize,
	pub w: *const f32,
	pub bias: *const f32,
	pub out: *mut f32,
	pub lo: f32,
	pub hi: f32,
}

macro_rules! gemm {
	($name:ident, $mr:literal, $n:literal, $lanes:literal $(, $feature:literal)?) => {
		$(#[target_feature(enable = $feature)])?
		unsafe fn $name(g: &Gemm) {
			unsafe {
				// $n 本のベクトルを、$mr 画素ぶん持つ。
				let at = |b: [*const f32; 2], i: usize| b[i * $lanes / P].add(i * $lanes % P);
				let start: [V; $n] = std::array::from_fn(|i| load(at(g.bias, i)));
				let mut acc = [start; $mr];
				for k in 0..g.depth {
					let w: [V; $n] = std::array::from_fn(|i| load(at(g.w, i).add(k * P)));
					let mut r = 0;
					while r < $mr {
						let x = set(*g.a.add(r * g.sa + k));
						let mut i = 0;
						while i < $n {
							acc[r][i] = fma(x, w[i], acc[r][i]);
							i += 1;
						}
						r += 1;
					}
				}
				let (lo, hi) = (set(g.lo), set(g.hi));
				for (r, acc) in acc.iter().enumerate() {
					for (i, v) in acc.iter().enumerate() {
						store(g.out.add(r * g.so + i * $lanes), min(max(*v, lo), hi));
					}
				}
			}
		}
	};
}

macro_rules! depthwise {
	($lanes:literal $(, $feature:literal)?) => {
		$(#[target_feature(enable = $feature)])?
		pub unsafe fn depthwise<const K: usize>(d: &Row) {
			unsafe {
				let from: &[*const f32; K] = &*d.from.cast();
				let (lo, hi) = (set(d.lo), set(d.hi));
				for x in 0..d.n {
					for i in 0..d.blocks * P / $lanes {
						let c = i * $lanes;
						let w = d.w.add(c / P * P * K + c % P);
						let at = x * d.step + c;
						let mut s = load(d.bias.add(c));
						let mut k = 0;
						while k < K {
							s = fma(load(from[k].add(at)), load(w.add(k * P)), s);
							k += 1;
						}
						store(d.out.add(x * d.blocks * P + c), min(max(s, lo), hi));
					}
				}
			}
		}
	};
}

#[cfg(target_arch = "x86_64")]
mod avx512 {
	use super::{Gemm, P, Row};
	use std::arch::x86_64::{
		__m512 as V, _mm512_fmadd_ps as fma, _mm512_loadu_ps as load, _mm512_max_ps as max, _mm512_min_ps as min, _mm512_set1_ps as set,
		_mm512_storeu_ps as store,
	};
	gemm!(two12, 12, 2, 16, "avx512f");
	gemm!(two4, 4, 2, 16, "avx512f");
	gemm!(two1, 1, 2, 16, "avx512f");
	gemm!(one12, 12, 1, 16, "avx512f");
	gemm!(one4, 4, 1, 16, "avx512f");
	gemm!(one1, 1, 1, 16, "avx512f");
	depthwise!(16, "avx512f");
	#[target_feature(enable = "avx512f")]
	pub unsafe fn gemm(g: &Gemm, rows: usize) -> usize {
		unsafe {
			match (rows, g.w[1].is_null()) {
				(12.., false) => (two12(g), 12).1,
				(4.., false) => (two4(g), 4).1,
				(_, false) => (two1(g), 1).1,
				(12.., _) => (one12(g), 12).1,
				(4.., _) => (one4(g), 4).1,
				_ => (one1(g), 1).1,
			}
		}
	}
}

#[cfg(target_arch = "x86_64")]
mod avx2 {
	use super::{Gemm, P, Row, each_panel};
	use std::arch::x86_64::{
		__m256 as V, _mm256_fmadd_ps as fma, _mm256_loadu_ps as load, _mm256_max_ps as max, _mm256_min_ps as min, _mm256_set1_ps as set,
		_mm256_storeu_ps as store,
	};
	gemm!(rows6, 6, 2, 8, "avx2,fma");
	gemm!(rows1, 1, 2, 8, "avx2,fma");
	depthwise!(8, "avx2,fma");
	#[target_feature(enable = "avx2,fma")]
	pub unsafe fn gemm(g: &Gemm, rows: usize) -> usize {
		let n = if rows >= 6 { 6 } else { 1 };
		each_panel(g, |g| unsafe { if n == 6 { rows6(g) } else { rows1(g) } });
		n
	}
}

mod plain {
	use super::{Gemm, P, Row, each_panel};
	type V = [f32; 4];
	#[inline(always)]
	unsafe fn load(p: *const f32) -> V {
		unsafe { p.cast::<V>().read_unaligned() }
	}
	#[inline(always)]
	unsafe fn store(p: *mut f32, v: V) {
		unsafe { p.cast::<V>().write_unaligned(v) }
	}
	#[inline(always)]
	fn set(v: f32) -> V {
		[v; 4]
	}
	#[inline(always)]
	fn fma(a: V, b: V, c: V) -> V {
		std::array::from_fn(|i| a[i] * b[i] + c[i])
	}
	#[inline(always)]
	fn min(a: V, b: V) -> V {
		std::array::from_fn(|i| if a[i] < b[i] { a[i] } else { b[i] })
	}
	#[inline(always)]
	fn max(a: V, b: V) -> V {
		std::array::from_fn(|i| if a[i] > b[i] { a[i] } else { b[i] })
	}
	gemm!(rows2, 2, 4, 4);
	gemm!(rows1, 1, 4, 4);
	depthwise!(4);
	pub unsafe fn gemm(g: &Gemm, rows: usize) -> usize {
		let n = if rows >= 2 { 2 } else { 1 };
		each_panel(g, |g| unsafe { if n == 2 { rows2(g) } else { rows1(g) } });
		n
	}
}

/// 束が2つある時も、1つずつ計算する。
#[inline(always)]
fn each_panel(g: &Gemm, f: impl Fn(&Gemm)) {
	for (p, (&w, &bias)) in g.w.iter().zip(&g.bias).enumerate() {
		if !w.is_null() {
			f(&Gemm {
				w: [w; 2],
				bias: [bias; 2],
				out: g.out.wrapping_add(p * P),
				..*g
			});
		}
	}
}

/// `rows` 画素。束が1つだけなら `w[1]` は空。
///
/// # Safety
/// `level` はこの CPU で使える物で、`g` の指す先は `rows` 画素ぶん読み書きできること。
pub unsafe fn gemm(level: Level, mut g: Gemm, mut rows: usize) {
	while rows > 0 {
		unsafe {
			let n = match level {
				#[cfg(target_arch = "x86_64")]
				Level::Avx512 => avx512::gemm(&g, rows),
				#[cfg(target_arch = "x86_64")]
				Level::Avx2 => avx2::gemm(&g, rows),
				Level::Plain => plain::gemm(&g, rows),
			};
			g.a = g.a.add(n * g.sa);
			g.out = g.out.add(n * g.so);
			rows -= n;
		}
	}
}

/// 窓の中の点の数 `k` は 9 か 25。
///
/// # Safety
/// `gemm` と同じ。
pub unsafe fn depthwise(level: Level, k: usize, d: &Row) {
	unsafe {
		match (k, level) {
			#[cfg(target_arch = "x86_64")]
			(9, Level::Avx512) => avx512::depthwise::<9>(d),
			#[cfg(target_arch = "x86_64")]
			(25, Level::Avx512) => avx512::depthwise::<25>(d),
			#[cfg(target_arch = "x86_64")]
			(9, Level::Avx2) => avx2::depthwise::<9>(d),
			#[cfg(target_arch = "x86_64")]
			(25, Level::Avx2) => avx2::depthwise::<25>(d),
			(9, Level::Plain) => plain::depthwise::<9>(d),
			(25, Level::Plain) => plain::depthwise::<25>(d),
			_ => panic!("window of {k}"),
		}
	}
}
