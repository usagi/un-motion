//! ほかのアプリと動きをやり取りするファイル。

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::Context;

use crate::{anim, bvh, clip::Clip, gltf, moves::Moves};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
	/// VRM の動き。
	Vrma,
	/// glTF の動き。中身は `.vrma` と同じ。
	Glb,
	Bvh,
	/// Unity の動き。
	Anim,
}

impl Kind {
	pub const ALL: [Self; 4] = [Self::Vrma, Self::Glb, Self::Bvh, Self::Anim];

	pub fn extension(self) -> &'static str {
		match self {
			Self::Vrma => "vrma",
			Self::Glb => "glb",
			Self::Bvh => "bvh",
			Self::Anim => "anim",
		}
	}

	pub fn of(path: &Path) -> Option<Self> {
		let extension = path.extension()?;
		Self::ALL.into_iter().find(|kind| extension.eq_ignore_ascii_case(kind.extension()))
	}

	pub(crate) fn read(self, bytes: &[u8]) -> anyhow::Result<Moves> {
		match self {
			Self::Vrma | Self::Glb => gltf::read(bytes),
			Self::Bvh => bvh::read(bytes),
			Self::Anim => anim::read(bytes),
		}
	}

	fn write(self, moves: &Moves) -> anyhow::Result<Vec<u8>> {
		match self {
			Self::Vrma | Self::Glb => gltf::write(moves),
			Self::Bvh => bvh::write(moves),
			Self::Anim => anim::write(moves),
		}
	}
}

/// 記録の `start` から `end` まで（ns）を、名前の終わりが示す形で書く。
pub fn save(clip: &mut Clip, start: u64, end: Option<u64>, path: &Path) -> anyhow::Result<()> {
	let kind = Kind::of(path).context("unknown kind of file")?;
	let end = end.unwrap_or(clip.length()).min(clip.length());
	let bytes = kind.write(&Moves::from_clip(clip, start, end)?)?;
	// 書きかけのファイルを残さない。人のファイルや、同時に書いている別の形とぶつからない名前にする。
	static COUNT: AtomicU32 = AtomicU32::new(0);
	let mut name = path.file_name().context("the file has no name")?.to_os_string();
	name.push(format!(".{}-{}.part", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
	let part = path.with_file_name(name);
	std::fs::File::create_new(&part)?
		.write_all(&bytes)
		.and_then(|()| std::fs::rename(&part, path))
		.inspect_err(|_| {
			let _ = std::fs::remove_file(&part);
		})?;
	Ok(())
}

#[cfg(test)]
#[path = "exchange_test.rs"]
mod tests;
