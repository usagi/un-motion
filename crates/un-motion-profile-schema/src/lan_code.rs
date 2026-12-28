//! 別の PC とつなぐ合言葉の文字。12 文字、60 ビット。
//!
//! 窓は Zenoh を持たないので、作る所と読む所だけをここに置く。
//! 書き方は `un_motion_frame_zenoh::lan::Code` と同じで、同じである事を `un-motion-core` の試験が見ている。

/// 見間違えやすい I・L・O・U を除いた 32 文字。
const LETTERS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const LEN: usize = 12;

/// 新しい合言葉。`ABCD-EFGH-JKMN` の形。
pub fn generate() -> Result<String, String> {
	let mut bytes = [0; LEN];
	getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
	Ok(join(bytes.map(|b| LETTERS[usize::from(b % 32)])))
}

/// 打ち込まれた文字を読み、決まった形に直す。大文字と小文字、区切り、`O` と `0`、`I`・`L` と `1` の違いは問わない。
pub fn parse(text: &str) -> Option<String> {
	let letters: Vec<u8> = text
		.chars()
		.filter(|c| !c.is_whitespace() && *c != '-')
		.map(|c| match c.to_ascii_uppercase() {
			'O' => Some(b'0'),
			'I' | 'L' => Some(b'1'),
			c => u8::try_from(c).ok().filter(|b| LETTERS.contains(b)),
		})
		.collect::<Option<_>>()?;
	letters.try_into().ok().map(join)
}

fn join(code: [u8; LEN]) -> String {
	let text = code.map(char::from);
	[&text[..4], &text[4..8], &text[8..]]
		.map(|part| part.iter().collect::<String>())
		.join("-")
}
