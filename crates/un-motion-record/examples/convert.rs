//! 動きのファイルの形を変える。`convert 元 先`
use std::path::Path;

fn main() -> anyhow::Result<()> {
	let [_, from, to] = std::env::args()
		.collect::<Vec<_>>()
		.try_into()
		.map_err(|_| anyhow::anyhow!("convert FROM TO"))?;
	let mut clip = un_motion_record::clip::Clip::open(Path::new(&from))?;
	un_motion_record::exchange::save(&mut clip, 0, None, Path::new(&to))
}
