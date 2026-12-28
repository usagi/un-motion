//! 回転の計算。並びは (x, y, z, w)。

pub(crate) type Q = [f32; 4];
pub(crate) type V = [f32; 3];

pub(crate) const STILL: Q = [0., 0., 0., 1.];

/// `b` の後に `a` をかける。
pub(crate) fn mul(a: Q, b: Q) -> Q {
	[
		a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
		a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
		a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
		a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
	]
}

pub(crate) fn inverse(q: Q) -> Q {
	[-q[0], -q[1], -q[2], q[3]]
}

/// 壊れた値は、回さない。
pub(crate) fn unit(q: Q) -> Q {
	let size = q.iter().map(|v| v * v).sum::<f32>().sqrt();
	if size.is_finite() && size > 1e-6 {
		q.map(|v| v / size)
	} else {
		STILL
	}
}

pub(crate) fn turn(q: Q, v: V) -> V {
	let axis = [q[0], q[1], q[2]];
	let t = cross(axis, v).map(|c| c * 2.);
	let u = cross(axis, t);
	[0, 1, 2].map(|i| v[i] + q[3] * t[i] + u[i])
}

/// 近い方の回り道を、同じ速さで通る。
pub(crate) fn between(a: Q, b: Q, x: f32) -> Q {
	let dot: f32 = a.iter().zip(&b).map(|(a, b)| a * b).sum();
	let (b, dot) = if dot < 0. { (b.map(|v| -v), -dot) } else { (b, dot) };
	let (p, q) = if dot > 0.9995 {
		(1. - x, x)
	} else {
		let angle = dot.acos();
		(((1. - x) * angle).sin() / angle.sin(), (x * angle).sin() / angle.sin())
	};
	unit([0, 1, 2, 3].map(|i| a[i] * p + b[i] * q))
}

/// `from` を `to` へ向ける、いちばん短い回転。
pub(crate) fn swing(from: V, to: V) -> Q {
	let (from, to) = (normal(from), normal(to));
	let dot = dot(from, to);
	if dot < -0.9999 {
		let side = if from[0].abs() < 0.9 { [1., 0., 0.] } else { [0., 1., 0.] };
		let [x, y, z] = normal(cross(from, side));
		return [x, y, z, 0.];
	}
	let [x, y, z] = cross(from, to);
	unit([x, y, z, 1. + dot])
}

/// 直交する3つの向き (右から順に x、y、z の行き先) を回転にする。
pub(crate) fn from_axes(x: V, y: V, z: V) -> Q {
	let trace = x[0] + y[1] + z[2];
	unit(if trace > 0. {
		[y[2] - z[1], z[0] - x[2], x[1] - y[0], trace + 1.]
	} else if x[0] > y[1] && x[0] > z[2] {
		[1. + x[0] - y[1] - z[2], y[0] + x[1], z[0] + x[2], y[2] - z[1]]
	} else if y[1] > z[2] {
		[y[0] + x[1], 1. + y[1] - x[0] - z[2], z[1] + y[2], z[0] - x[2]]
	} else {
		[z[0] + x[2], z[1] + y[2], 1. + z[2] - x[0] - y[1], x[1] - y[0]]
	})
}

pub(crate) fn about(axis: usize, angle: f32) -> Q {
	let (s, w) = (angle * 0.5).sin_cos();
	let mut q = [0., 0., 0., w];
	q[axis] = s;
	q
}

pub(crate) fn dot(a: V, b: V) -> f32 {
	a.iter().zip(&b).map(|(a, b)| a * b).sum()
}

pub(crate) fn cross(a: V, b: V) -> V {
	[a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub(crate) fn add(a: V, b: V) -> V {
	[a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub(crate) fn sub(a: V, b: V) -> V {
	[a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(crate) fn length(v: V) -> f32 {
	dot(v, v).sqrt()
}

pub(crate) fn normal(v: V) -> V {
	let size = length(v);
	if size > 1e-9 { v.map(|c| c / size) } else { [0., 1., 0.] }
}

/// 左手系と右手系の間。x だけを裏返す。glTF と BVH は、正面が +Z、本人の左が +X になる。
pub(crate) fn mirror(q: Q) -> Q {
	[q[0], -q[1], -q[2], q[3]]
}

pub(crate) fn mirror_place(v: V) -> V {
	[-v[0], v[1], v[2]]
}
