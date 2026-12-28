//! プログラムに入れた、7つのモデルの束。中身は圧縮していない ZIP。
use crate::tflite::Model;

static TASK: &[u8] = include_bytes!("../model/holistic_landmarker.task");

pub fn model(name: &str) -> Model {
	let u16 = |at: usize| u16::from_le_bytes([TASK[at], TASK[at + 1]]) as usize;
	let u32 = |at: usize| u16(at) | u16(at + 2) << 16;
	// 末尾の目次(EOCD)から、名前の合う1件を探す。
	let end = TASK.windows(4).rposition(|w| w == b"PK\x05\x06").expect("a ZIP file");
	let mut at = u32(end + 16);
	for _ in 0..u16(end + 10) {
		let (packed, size, long) = (u16(at + 10), u32(at + 24), u16(at + 28));
		if TASK[at + 46..][..long].strip_suffix(b".tflite") == Some(name.as_bytes()) {
			assert_eq!(packed, 0, "{name} is compressed");
			let head = u32(at + 42);
			let from = head + 30 + u16(head + 26) + u16(head + 28);
			return Model::parse(&TASK[from..from + size]);
		}
		at += 46 + long + u16(at + 30) + u16(at + 32);
	}
	panic!("no model named {name}");
}
