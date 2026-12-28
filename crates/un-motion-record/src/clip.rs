//! 動きの記録ファイル（`.unmotion`）。
//!
//! 先頭に印と版、その後に、およそ 1 秒ごとにまとめて縮めた塊が続く。
//! 塊ごとに読めるので、書いている途中で落ちても、最後の 1 秒ほどを失うだけで済む。
//!
//! ```text
//! 印 "UNMR" | 版 u32 | 性質 u32 | 塊*
//! 塊 = 長さ u32 | zlib( (時刻 u64 ns | 長さ u32 | MessagePack の UNMotionFrame)* )
//! ```
//!
//! 性質の 1 桁目は、送った通りの動きなら 1、姿勢の合わせ方などをかける前なら 0。ほかの桁は 0。
//! 数は、すべてリトルエンディアン。時刻は、記録の始まりを 0 とする。

use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, bail, ensure};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use un_motion_frame::{MotionHeader, MotionMetadata, UNMotionFrame};

use crate::{blend::mix, exchange::Kind};

const MAGIC: [u8; 4] = *b"UNMR";
const VERSION: u32 = 1;
const AS_SENT: u32 = 1;
const SECOND: u64 = 1_000_000_000;
/// 1 つの塊を展開した大きさの上限。壊れたファイルで、メモリーを使い切らないため。
const MAX_BLOCK: u64 = 64 << 20;
/// 記録の長さの上限（1 日）。
const MAX_LENGTH: u64 = 24 * 3600 * SECOND;
/// 終わりから始めへ、なめらかにつなぐ長さ。
const JOIN: u64 = SECOND / 2;

pub const EXTENSION: &str = "unmotion";

/// 動きとして読めるファイルか。
pub fn is_motion(path: &Path) -> bool {
	Kind::of(path).is_some() || path.extension().is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))
}

/// 記録を書く。動きのほかは残さない。
pub struct ClipWriter<W: Write> {
	writer: W,
	block: Vec<u8>,
	block_start: u64,
	last: Option<u64>,
}

impl<W: Write> ClipWriter<W> {
	/// `as_sent` は、送った通りの動きか。違えば、流す時に合わせ方をかける。
	pub fn new(mut writer: W, as_sent: bool) -> anyhow::Result<Self> {
		writer.write_all(&MAGIC)?;
		writer.write_all(&VERSION.to_le_bytes())?;
		writer.write_all(&if as_sent { AS_SENT } else { 0 }.to_le_bytes())?;
		writer.flush()?;
		Ok(Self {
			writer,
			block: Vec::new(),
			block_start: 0,
			last: None,
		})
	}

	/// `at` は、記録を始めてからの時刻。前の物より進んでいなければ、少しだけ進める。
	pub fn write(&mut self, at: u64, frame: &UNMotionFrame) -> anyhow::Result<()> {
		let at = self.last.map_or(at, |last| at.max(last + 1));
		if self.block.is_empty() {
			self.block_start = at;
		} else if at - self.block_start >= SECOND {
			self.end_block()?;
			self.block_start = at;
		}
		self.last = Some(at);
		self.block.extend(at.to_le_bytes());
		let place = self.block.len();
		self.block.extend([0; 4]);
		rmp_serde::encode::write_named(&mut self.block, &plain(frame)).context("could not encode the motion")?;
		let len = u32::try_from(self.block.len() - place - 4).context("one frame is too large")?;
		self.block[place..place + 4].copy_from_slice(&len.to_le_bytes());
		Ok(())
	}

	fn end_block(&mut self) -> anyhow::Result<()> {
		if self.block.is_empty() {
			return Ok(());
		}
		let mut packed = ZlibEncoder::new(Vec::new(), Compression::fast());
		packed.write_all(&self.block)?;
		let packed = packed.finish()?;
		self.writer.write_all(&u32::try_from(packed.len())?.to_le_bytes())?;
		self.writer.write_all(&packed)?;
		self.writer.flush()?;
		self.block.clear();
		Ok(())
	}

	pub fn finish(mut self) -> anyhow::Result<W> {
		self.end_block()?;
		Ok(self.writer)
	}
}

/// 動きだけにする。カメラの名前や時計の時刻は、人に渡しうるので残さない。
fn plain(frame: &UNMotionFrame) -> UNMotionFrame {
	let mut frame = frame.clone();
	let kept = frame.header;
	frame.header = MotionHeader {
		coordinate_space: kept.coordinate_space,
		handedness: kept.handedness,
		length_unit: kept.length_unit,
		..MotionHeader::new(0)
	};
	frame.sources.clear();
	prepare_replay(&mut frame);
	frame.metadata = MotionMetadata::default();
	frame
}

// A clip can outlive the sender and the source table. This also repairs old clips in memory.
fn prepare_replay(frame: &mut UNMotionFrame) {
	frame.sender_id = None;
	let n = frame.sources.len();
	let repair = |v: &mut Option<u16>| {
		if v.is_some_and(|i| usize::from(i) >= n) {
			*v = None;
		}
	};
	if let Some(pose) = frame.body.as_mut().and_then(|b| b.humanoid.as_mut()) {
		for b in &mut pose.bones {
			repair(&mut b.source_index);
		}
	}
	if let Some(face) = &mut frame.face {
		for e in &mut face.expressions {
			repair(&mut e.source_index);
		}
	}
	if let Some(eyes) = &mut frame.eyes {
		for g in [&mut eyes.left_gaze, &mut eyes.right_gaze, &mut eyes.combined_gaze]
			.into_iter()
			.flatten()
		{
			repair(&mut g.source_index);
		}
	}
	for s in &mut frame.signals {
		repair(&mut s.source_index);
	}
}

struct Block {
	start: u64,
	packed: Vec<u8>,
}

/// 時刻と、その時の動き。
type Shown = (u64, UNMotionFrame);
type Frames = Arc<Vec<Shown>>;

/// 読み込んだ記録。縮めたまま持ち、要る所だけを開く。
pub struct Clip {
	as_sent: bool,
	blocks: Vec<Block>,
	end: u64,
	open: Vec<(usize, Frames)>,
}

impl Clip {
	/// 記録か、ほかのアプリの動きのファイルを読む。
	pub fn open(path: &Path) -> anyhow::Result<Self> {
		let cannot = || format!("cannot read {}", path.display());
		if let Some(kind) = Kind::of(path) {
			let bytes = std::fs::read(path).with_context(cannot)?;
			return kind.read(&bytes).and_then(|moves| moves.into_clip()).with_context(cannot);
		}
		let file = std::fs::File::open(path).with_context(cannot)?;
		Self::read(std::io::BufReader::new(file)).with_context(cannot)
	}

	pub fn read(mut reader: impl Read) -> anyhow::Result<Self> {
		let as_sent = read_head(&mut reader)?;
		let (mut blocks, mut end) = (Vec::new(), 0);
		while let Some(packed) = next_block(&mut reader)? {
			let frames = unpack(&packed)?;
			let (Some(first), Some(last)) = (frames.first(), frames.last()) else {
				continue;
			};
			ensure!(blocks.is_empty() || first.0 > end, "the recording is out of order");
			end = last.0;
			ensure!(end <= MAX_LENGTH, "the recording is too long");
			blocks.push(Block { start: first.0, packed });
		}
		ensure!(!blocks.is_empty(), "the recording is empty");
		Ok(Self {
			as_sent,
			blocks,
			end,
			open: Vec::new(),
		})
	}

	/// 送った通りの動きか。
	pub fn as_sent(&self) -> bool {
		self.as_sent
	}

	/// 最後の動きまでの長さ（ns）。
	pub fn length(&self) -> u64 {
		self.end
	}

	fn frames(&mut self, index: usize) -> anyhow::Result<Frames> {
		if let Some((_, frames)) = self.open.iter().find(|(i, _)| *i == index) {
			return Ok(frames.clone());
		}
		let frames = Arc::new(unpack(&self.blocks[index].packed)?);
		// つなぎ目では、終わりと始めの 2 つを行き来する。
		if self.open.len() >= 3 {
			self.open.remove(0);
		}
		self.open.push((index, frames.clone()));
		Ok(frames)
	}

	/// `at` をはさむ 2 つの動き。最後の動きの後なら、後ろは無い。
	pub(crate) fn around(&mut self, at: u64) -> anyhow::Result<(Shown, Option<Shown>)> {
		let index = self.blocks.partition_point(|b| b.start <= at).saturating_sub(1);
		let frames = self.frames(index)?;
		let next = frames.partition_point(|f| f.0 <= at);
		let before = frames[next.saturating_sub(1)].clone();
		let after = match frames.get(next) {
			Some(after) => Some(after.clone()),
			None if index + 1 < self.blocks.len() => Some(self.frames(index + 1)?[0].clone()),
			None => None,
		};
		let inside = before.0 <= at;
		Ok((before, after.filter(|_| inside)))
	}

	/// `at` までに来た、最後の動きの時刻と中身。
	fn at(&mut self, at: u64) -> anyhow::Result<(u64, UNMotionFrame)> {
		let index = self.blocks.partition_point(|b| b.start <= at).saturating_sub(1);
		let frames = self.frames(index)?;
		let place = frames.partition_point(|f| f.0 <= at).saturating_sub(1);
		Ok(frames[place].clone())
	}
}

/// 送った通りの動きを録った物か。先頭だけを読む。ほかのアプリの動きは、出来上がった動きとみなす。
pub fn is_as_sent(path: &Path) -> anyhow::Result<bool> {
	if Kind::of(path).is_some() {
		return Ok(true);
	}
	read_head(&mut std::fs::File::open(path)?)
}

fn read_head(reader: &mut impl Read) -> anyhow::Result<bool> {
	let mut head = [0; 12];
	reader.read_exact(&mut head).context("not a motion recording")?;
	ensure!(head[..4] == MAGIC, "not a motion recording");
	let version = u32::from_le_bytes(head[4..8].try_into()?);
	let kind = u32::from_le_bytes(head[8..].try_into()?);
	ensure!(version == VERSION && kind <= AS_SENT, "made by a newer version ({version}, {kind})");
	Ok(kind == AS_SENT)
}

/// 書きかけで終わった塊は、無かった物とする。
fn next_block(reader: &mut impl Read) -> anyhow::Result<Option<Vec<u8>>> {
	let mut len = [0; 4];
	if !fill(reader, &mut len)? {
		return Ok(None);
	}
	let len = u64::from(u32::from_le_bytes(len));
	ensure!(len <= MAX_BLOCK, "the recording is broken");
	let mut packed = Vec::new();
	reader.take(len).read_to_end(&mut packed)?;
	Ok((packed.len() as u64 == len).then_some(packed))
}

fn fill(reader: &mut impl Read, buffer: &mut [u8]) -> anyhow::Result<bool> {
	match reader.read_exact(buffer) {
		Ok(()) => Ok(true),
		Err(e) if e.kind() == ErrorKind::UnexpectedEof => Ok(false),
		Err(e) => Err(e.into()),
	}
}

fn unpack(packed: &[u8]) -> anyhow::Result<Vec<(u64, UNMotionFrame)>> {
	let mut plain = Vec::new();
	ZlibDecoder::new(packed)
		.take(MAX_BLOCK + 1)
		.read_to_end(&mut plain)
		.context("the recording is broken")?;
	ensure!(plain.len() as u64 <= MAX_BLOCK, "the recording is broken");
	let mut rest = plain.as_slice();
	let mut frames: Vec<(u64, UNMotionFrame)> = Vec::new();
	while !rest.is_empty() {
		let Some((head, body)) = rest.split_at_checked(12) else {
			bail!("the recording is broken");
		};
		let at = u64::from_le_bytes(head[..8].try_into()?);
		let len = u32::from_le_bytes(head[8..].try_into()?) as usize;
		let Some((frame, next)) = body.split_at_checked(len) else {
			bail!("the recording is broken");
		};
		ensure!(frames.last().is_none_or(|f| at > f.0), "the recording is out of order");
		let mut sample = rmp_serde::from_slice(frame).context("the recording is broken")?;
		prepare_replay(&mut sample);
		frames.push((at, sample));
		rest = next;
	}
	Ok(frames)
}

/// 記録のどこを、どう繰り返すか。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Play {
	pub start: u64,
	pub end: Option<u64>,
	pub repeat: bool,
}

/// 経った時間から、その時の動きを出す。
pub struct Player {
	clip: Clip,
	start: u64,
	length: u64,
	join: u64,
	repeat: bool,
	/// 周、動きの時刻、つなぎ目の進み具合。
	last: Option<(u64, u64, Option<u64>)>,
}

#[derive(Debug, PartialEq)]
pub enum Now {
	/// 前と同じ動き。
	Same,
	Next(Box<UNMotionFrame>),
	/// 1 回だけの再生が終わった。
	Finished,
}

impl Player {
	pub fn new(clip: Clip, play: Play) -> anyhow::Result<Self> {
		let end = play.end.unwrap_or(clip.length()).min(clip.length());
		ensure!(play.start < end, "nothing is left between the start and the end");
		let length = end - play.start;
		Ok(Self {
			clip,
			start: play.start,
			length,
			join: if play.repeat { JOIN.min(length / 4) } else { 0 },
			repeat: play.repeat,
			last: None,
		})
	}

	pub fn at(&mut self, elapsed: u64) -> anyhow::Result<Now> {
		// つなぐ分だけ重ねるので、1 周はその分短い。
		let period = self.length - self.join;
		let (round, phase) = if self.repeat {
			(elapsed / period, elapsed % period)
		} else {
			(0, elapsed.min(self.length))
		};
		let joining = round > 0 && phase < self.join;
		let (at, frame) = self.clip.at(self.start + phase)?;
		// つなぐ間は、元の動きが変わらなくても混ぜ方が変わる。
		let shown = Some((round, at, joining.then_some(phase / (SECOND / 60))));
		if self.last == shown {
			// 終わりの姿勢を届けてから終える。
			return Ok(if !self.repeat && elapsed > self.length {
				Now::Finished
			} else {
				Now::Same
			});
		}
		self.last = shown;
		if !joining {
			return Ok(Now::Next(Box::new(frame)));
		}
		let (_, before) = self.clip.at(self.start + period + phase)?;
		let x = phase as f32 / self.join as f32;
		Ok(Now::Next(Box::new(mix(&before, &frame, x * x * (3. - 2. * x)))))
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use un_motion_frame::{FaceMotion, MotionSourceInfo, MotionSourceKind, TrackingState};

	fn frame(value: f32) -> UNMotionFrame {
		let mut frame = UNMotionFrame::new(7);
		frame.header.capture_timestamp_ns = 123;
		frame.header.stream_id = Some("secret".into());
		frame.metadata.producer = Some("secret".into());
		frame.sources.push(MotionSourceInfo {
			source_id: "secret".into(),
			source_kind: MotionSourceKind::WebcamPose,
			display_name: Some("secret".into()),
			confidence: 1.,
			latency_ns: None,
			state: TrackingState::Valid,
		});
		frame.face = Some(FaceMotion {
			tracking_state: TrackingState::Valid,
			confidence: value,
			head: None,
			expressions: Vec::new(),
		});
		frame
	}

	/// 毎秒 10 コマ、`seconds` 秒。確からしさが 0 から 1 へ増える。
	fn recorded(seconds: u64) -> Vec<u8> {
		let mut writer = ClipWriter::new(Vec::new(), true).unwrap();
		let count = seconds * 10;
		for n in 0..=count {
			writer.write(n * SECOND / 10, &frame(n as f32 / count as f32)).unwrap();
		}
		writer.finish().unwrap()
	}

	fn value(now: Now) -> f32 {
		let Now::Next(frame) = now else { panic!("{now:?}") };
		frame.face.unwrap().confidence
	}

	fn play(repeat: bool) -> Play {
		Play {
			start: 0,
			end: None,
			repeat,
		}
	}

	#[test]
	fn replay_is_not_the_original_sender() {
		use un_motion_frame::{ExpressionSample, SampleState};
		let mut input = frame(1.);
		input.sender_id = Some("recorded".into());
		input.face.as_mut().unwrap().expressions.push(ExpressionSample {
			name: "blink".into(),
			value: 0.25,
			confidence: 1.,
			state: SampleState::Valid,
			source_index: Some(0),
		});
		let index = |f: &UNMotionFrame| f.face.as_ref().unwrap().expressions[0].source_index;
		let clean = plain(&input);
		assert_eq!(index(&input), Some(0));
		assert_eq!(index(&clean), None);
		assert!(clean.sender_id.is_none());
		prepare_replay(&mut input);
		assert_eq!(index(&input), Some(0));
		input.sources.clear();
		input.sender_id = Some("old".into());
		let data = rmp_serde::to_vec_named(&input).unwrap();
		let mut block = ZlibEncoder::new(Vec::new(), Compression::fast());
		block.write_all(&0u64.to_le_bytes()).unwrap();
		block.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
		block.write_all(&data).unwrap();
		let samples = unpack(&block.finish().unwrap()).unwrap();
		assert_eq!(index(&samples[0].1), None);
		assert!(samples[0].1.sender_id.is_none());
		assert_eq!(samples[0].1.face.as_ref().unwrap().expressions[0].value, 0.25);
	}

	#[test]
	fn only_the_motion_is_kept() {
		let bytes = recorded(3);
		let mut clip = Clip::read(&bytes[..]).unwrap();
		assert_eq!((clip.length(), clip.blocks.len()), (3 * SECOND, 4));
		let before = ClipWriter::new(Vec::new(), false).unwrap().finish().unwrap();
		assert!(clip.as_sent() && !read_head(&mut &before[..]).unwrap());
		let (at, kept) = clip.at(SECOND + 1).unwrap();
		assert_eq!((at, kept.header.capture_timestamp_ns), (SECOND, 0));
		assert!(!format!("{kept:?}").contains("secret"));
	}

	#[test]
	fn a_recording_cut_short_keeps_what_was_written() {
		let bytes = recorded(3);
		for cut in 1..60 {
			let clip = Clip::read(&bytes[..bytes.len() - cut]).unwrap();
			assert_eq!(clip.length(), 29 * SECOND / 10);
		}
		assert!(Clip::read(&bytes[..12]).is_err());
		assert!(Clip::read(&b"not a recording"[..]).is_err());
		for place in [4, 8] {
			let mut newer = bytes.clone();
			newer[place] = 9;
			assert!(Clip::read(&newer[..]).is_err());
		}
		// 中ほどが壊れていても、落ちずに断る。
		for place in (12..bytes.len()).step_by(3) {
			let mut broken = bytes.clone();
			broken[place] ^= 0x55;
			let _ = Clip::read(&broken[..]);
		}
	}

	#[test]
	fn once_plays_to_the_end_and_stops() {
		let mut player = Player::new(Clip::read(&recorded(2)[..]).unwrap(), play(false)).unwrap();
		assert_eq!(value(player.at(0).unwrap()), 0.);
		assert_eq!(player.at(SECOND / 20).unwrap(), Now::Same);
		assert_eq!(value(player.at(SECOND).unwrap()), 0.5);
		assert_eq!(value(player.at(2 * SECOND).unwrap()), 1.);
		assert_eq!(player.at(2 * SECOND + 1).unwrap(), Now::Finished);
	}

	#[test]
	fn the_last_pose_is_given_even_when_asked_late() {
		let mut player = Player::new(Clip::read(&recorded(2)[..]).unwrap(), play(false)).unwrap();
		assert!(value(player.at(2 * SECOND - 1).unwrap()) < 1.);
		assert_eq!(value(player.at(2 * SECOND + 1).unwrap()), 1.);
		assert_eq!(player.at(2 * SECOND + 2).unwrap(), Now::Finished);
	}

	#[test]
	fn a_recording_longer_than_a_day_is_refused() {
		let mut writer = ClipWriter::new(Vec::new(), true).unwrap();
		writer.write(0, &frame(0.)).unwrap();
		writer.write(u64::MAX, &frame(1.)).unwrap();
		assert!(Clip::read(&writer.finish().unwrap()[..]).is_err());
	}

	#[test]
	fn a_join_moves_on_even_while_the_start_stands_still() {
		let mut writer = ClipWriter::new(Vec::new(), true).unwrap();
		for (at, v) in [(0, 0.), (SECOND, 0.5), (2 * SECOND, 1.)] {
			writer.write(at, &frame(v)).unwrap();
		}
		let mut player = Player::new(Clip::read(&writer.finish().unwrap()[..]).unwrap(), play(true)).unwrap();
		let from = 2 * SECOND - JOIN;
		let moved = (0..30)
			.filter(|n| matches!(player.at(from + n * SECOND / 60).unwrap(), Now::Next(_)))
			.count();
		assert!(moved > 25, "{moved}");
	}

	#[test]
	fn a_repeat_joins_the_end_to_the_start_without_a_jump() {
		let part = Play {
			start: SECOND,
			end: Some(3 * SECOND),
			repeat: true,
		};
		let mut player = Player::new(Clip::read(&recorded(4)[..]).unwrap(), part).unwrap();
		let mut before = value(player.at(0).unwrap());
		assert_eq!(before, 0.25);
		let mut round = Vec::new();
		for n in 1..60 {
			let now = match player.at(n * SECOND / 10).unwrap() {
				Now::Same => before,
				next => value(next),
			};
			assert!((0.25..=0.75).contains(&now) && (now - before).abs() < 0.2, "{n}: {before} -> {now}");
			before = now;
			round.push(now);
		}
		// 2 周目からは、同じ動きを繰り返す。
		assert!(round[15..30].iter().zip(&round[30..45]).all(|(a, b)| (a - b).abs() < 1e-5));
	}

	#[test]
	fn an_empty_part_is_refused() {
		let clip = || Clip::read(&recorded(1)[..]).unwrap();
		assert!(
			Player::new(
				clip(),
				Play {
					start: SECOND,
					..play(true)
				}
			)
			.is_err()
		);
		let part = Play {
			start: SECOND / 2,
			end: Some(SECOND / 2),
			repeat: true,
		};
		assert!(Player::new(clip(), part).is_err());
	}
}
