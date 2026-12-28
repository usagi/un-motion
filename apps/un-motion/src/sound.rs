//! 合わせている間の合図の音。目をそらしたり閉じたりしていても、次へ進む時が分かるように鳴らす。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
	/// 秒読み。
	Tick,
	/// 1つ終わった。
	Next,
	Done,
	Failed,
}

/// 小さめに鳴らす。
#[cfg(any(windows, test))]
const LOUDNESS: f32 = 0.16;
#[cfg(any(windows, test))]
const RATE: u32 = 22_050;

#[cfg(any(windows, test))]
impl Sound {
	/// 高さ (Hz) と長さ (秒)。
	fn notes(self) -> &'static [(f32, f32)] {
		match self {
			Self::Tick => &[(660., 0.07)],
			Self::Next => &[(988., 0.14)],
			Self::Done => &[(784., 0.12), (988., 0.12), (1319., 0.24)],
			Self::Failed => &[(440., 0.16), (330., 0.26)],
		}
	}

	fn wav(self) -> Vec<u8> {
		let mut data = Vec::new();
		for &(pitch, seconds) in self.notes() {
			let count = (RATE as f32 * seconds) as usize;
			for i in 0..count {
				let (t, left) = (i as f32 / RATE as f32, (count - i) as f32 / RATE as f32);
				// 頭と終わりを滑らかにして、ぷつっと鳴らさない。
				let shape = (t / 0.008).min(1.) * (left / (seconds * 0.7)).min(1.);
				let value = (std::f32::consts::TAU * pitch * t).sin() * shape * LOUDNESS;
				data.extend(((value * f32::from(i16::MAX)) as i16).to_le_bytes());
			}
		}
		let mut wav = Vec::with_capacity(44 + data.len());
		wav.extend(b"RIFF");
		wav.extend((36 + data.len() as u32).to_le_bytes());
		wav.extend(b"WAVEfmt ");
		wav.extend(16_u32.to_le_bytes());
		wav.extend([1_u16, 1].map(u16::to_le_bytes).concat());
		wav.extend([RATE, RATE * 2].map(u32::to_le_bytes).concat());
		wav.extend([2_u16, 16].map(u16::to_le_bytes).concat());
		wav.extend(b"data");
		wav.extend((data.len() as u32).to_le_bytes());
		wav.extend(data);
		wav
	}
}

#[cfg(windows)]
pub fn play(sound: Sound) {
	use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT};
	// 鳴り終わるまで待つので、別のスレッドで鳴らす。
	std::thread::spawn(move || {
		let wav = sound.wav();
		unsafe { PlaySoundW(wav.as_ptr().cast(), std::ptr::null_mut(), SND_MEMORY | SND_NODEFAULT) };
	});
}

#[cfg(not(windows))]
pub fn play(_: Sound) {}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn every_sound_is_a_short_quiet_wave() {
		for sound in [Sound::Tick, Sound::Next, Sound::Done, Sound::Failed] {
			let wav = sound.wav();
			assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize, wav.len() - 8);
			assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize, wav.len() - 44);
			assert!(wav.len() < RATE as usize * 2);
			let loudest = wav[44..]
				.chunks(2)
				.map(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs())
				.max()
				.unwrap();
			assert!((3_000..6_000).contains(&loudest), "{loudest}");
		}
	}
}
