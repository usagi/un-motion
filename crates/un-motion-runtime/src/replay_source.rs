//! 録った動きを、入力として流す。

use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use un_motion_frame::{MotionSourceInfo, MotionSourceKind, TimestampBasis, TrackingState, UNMotionFrame};
use un_motion_record::clip::{Clip, Now, Play, Player};

use crate::{MotionFrameSource, SourceTelemetryHandle};

pub struct ReplaySource {
	player: Player,
	begun: Option<Instant>,
	sequence: u64,
	telemetry: SourceTelemetryHandle,
}

impl ReplaySource {
	pub fn open(source_id: impl Into<String>, path: &Path, play: Play) -> anyhow::Result<Self> {
		Ok(Self {
			player: Player::new(Clip::open(path)?, play)?,
			begun: None,
			sequence: 0,
			telemetry: SourceTelemetryHandle::new("replay-receive", source_id),
		})
	}
}

impl MotionFrameSource for ReplaySource {
	fn next_frame(&mut self) -> anyhow::Result<Option<UNMotionFrame>> {
		let elapsed = self.begun.get_or_insert_with(Instant::now).elapsed();
		let mut frame = match self.player.at(elapsed.as_nanos() as u64)? {
			Now::Next(frame) => *frame,
			Now::Same => return Ok(None),
			Now::Finished => {
				self.telemetry.atomics.finished.store(true, Ordering::Relaxed);
				return Ok(None);
			}
		};
		self.sequence += 1;
		let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u64;
		frame.header.sequence = self.sequence;
		frame.header.timestamp_basis = TimestampBasis::UnixEpoch;
		frame.header.capture_timestamp_ns = now;
		frame.header.frame_timestamp_ns = now;
		frame.header.processed_timestamp_ns = now;
		frame.sources.push(MotionSourceInfo {
			source_id: self.telemetry.source_id.clone(),
			source_kind: MotionSourceKind::Replay,
			display_name: None,
			confidence: 1.,
			latency_ns: None,
			state: TrackingState::Valid,
		});
		self.telemetry.atomics.raw_received.fetch_add(1, Ordering::Relaxed);
		self.telemetry.atomics.frames_emitted.fetch_add(1, Ordering::Relaxed);
		Ok(Some(frame))
	}

	fn telemetry_handle(&self) -> Option<SourceTelemetryHandle> {
		Some(self.telemetry.clone())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use un_motion_record::clip::ClipWriter;

	#[test]
	fn a_recording_plays_once_with_the_clock_of_now() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("a.unmotion");
		let mut clip = ClipWriter::new(std::fs::File::create(&path).unwrap(), false).unwrap();
		for n in 0..4 {
			clip.write(n * 20_000_000, &UNMotionFrame::new(9)).unwrap();
		}
		clip.finish().unwrap();
		let play = Play {
			start: 0,
			end: None,
			repeat: false,
		};
		let mut source = ReplaySource::open("a", &path, play).unwrap();
		let telemetry = source.telemetry_handle().unwrap();
		let mut frames = Vec::new();
		let begun = Instant::now();
		while !telemetry.atomics.finished.load(Ordering::Relaxed) {
			assert!(begun.elapsed().as_secs() < 5);
			frames.extend(source.next_frame().unwrap());
			std::thread::sleep(std::time::Duration::from_millis(1));
		}
		assert!((2..=4).contains(&frames.len()));
		assert!(frames.windows(2).all(
			|f| f[1].header.sequence == f[0].header.sequence + 1 && f[1].header.capture_timestamp_ns > f[0].header.capture_timestamp_ns
		));
	}
}
