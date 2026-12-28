//! 動いている入力から、動きを記録する。書くのは別のスレッドで、動きを待たせない。

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use un_motion_frame::UNMotionFrame;
use un_motion_record::clip::ClipWriter;

/// 止め忘れで、ディスクを使い続けないため。
pub const LONGEST: Duration = Duration::from_secs(600);
/// カメラが付けた時刻と届いた時刻の差が、これより開いたら、届いた時刻を使う。
const DRIFT: u64 = 250_000_000;

/// 録る動きを、送る動きと同じにする。書き手のスレッドで動く。
pub type AsSent = Box<dyn FnMut(&mut UNMotionFrame) + Send>;

#[derive(Debug, Default)]
pub struct RecordTap {
	now: Mutex<Option<Recording>>,
	/// 録った長さ（ミリ秒）。録っていない間は 0。
	length: AtomicU64,
}

#[derive(Debug)]
struct Recording {
	path: PathBuf,
	begun: Instant,
	first: Option<(Instant, u64)>,
	frames: Sender<(u64, Arc<UNMotionFrame>)>,
	writer: JoinHandle<anyhow::Result<()>>,
}

impl Recording {
	fn end(self) -> anyhow::Result<PathBuf> {
		drop(self.frames);
		self.writer.join().map_err(|_| anyhow!("the writer stopped unexpectedly"))??;
		Ok(self.path)
	}
}

impl RecordTap {
	/// `path` に録り始める。ある物には書かない。`as_sent` が無ければ、入力から来たままを録る。
	pub fn begin(&self, path: &Path, mut as_sent: Option<AsSent>) -> anyhow::Result<()> {
		let mut now = self.now.lock().unwrap();
		anyhow::ensure!(now.is_none(), "already recording");
		if let Some(folder) = path.parent() {
			std::fs::create_dir_all(folder)?;
		}
		let file = File::create_new(path).with_context(|| format!("cannot create {}", path.display()))?;
		let mut clip = ClipWriter::new(BufWriter::new(file), as_sent.is_some())?;
		let (frames, rx) = mpsc::channel::<(u64, Arc<UNMotionFrame>)>();
		let writer = thread::Builder::new().name("un-motion-record".into()).spawn(move || {
			for (at, frame) in rx {
				let mut frame = Arc::unwrap_or_clone(frame);
				if let Some(as_sent) = &mut as_sent {
					as_sent(&mut frame);
				}
				clip.write(at, &frame)?;
			}
			clip.finish()?.into_inner().map_err(|e| e.into_error())?.sync_all()?;
			Ok(())
		})?;
		*now = Some(Recording {
			path: path.to_owned(),
			begun: Instant::now(),
			first: None,
			frames,
			writer,
		});
		self.length.store(1, Ordering::Relaxed);
		Ok(())
	}

	/// 録っている間だけ、書き手へ渡す。
	pub fn offer(&self, frame: &Arc<UNMotionFrame>) {
		if self.length() == Duration::ZERO {
			return;
		}
		let mut now = self.now.lock().unwrap();
		let Some(recording) = now.as_mut() else { return };
		let captured = frame.header.capture_timestamp_ns;
		let (begun, first) = *recording.first.get_or_insert_with(|| (Instant::now(), captured));
		let arrived = begun.elapsed().as_nanos() as u64;
		let at = captured
			.checked_sub(first)
			.filter(|at| at.abs_diff(arrived) < DRIFT)
			.unwrap_or(arrived);
		let full = recording.begun.elapsed() >= LONGEST;
		if full || recording.frames.send((at, frame.clone())).is_err() {
			let ended = now.take().map(Recording::end);
			self.length.store(0, Ordering::Relaxed);
			if let Some(Err(error)) = ended {
				tracing::warn!(target: "un_motion_runtime::record_tap", %error, "the recording stopped");
			}
			return;
		}
		self.length
			.store((recording.begun.elapsed().as_millis() as u64).max(1), Ordering::Relaxed);
	}

	/// 録り終える。録っていなければ `None`。
	pub fn end(&self) -> anyhow::Result<Option<PathBuf>> {
		let recording = self.now.lock().unwrap().take();
		self.length.store(0, Ordering::Relaxed);
		recording.map(Recording::end).transpose()
	}

	pub fn length(&self) -> Duration {
		Duration::from_millis(self.length.load(Ordering::Relaxed))
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use un_motion_record::clip::Clip;

	#[test]
	fn a_recording_keeps_the_pace_of_the_camera() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("recordings/a.unmotion");
		let tap = RecordTap::default();
		let offer = |ms: u64| {
			let mut frame = UNMotionFrame::new(1);
			frame.header.capture_timestamp_ns = 5_000_000_000 + ms * 1_000_000;
			tap.offer(&Arc::new(frame));
		};
		offer(0);
		assert!(tap.end().unwrap().is_none());
		tap.begin(&path, None).unwrap();
		assert!(tap.begin(&path, None).is_err());
		for ms in [0, 33, 66, 100] {
			offer(ms);
		}
		assert!(tap.length() > Duration::ZERO);
		assert_eq!(tap.end().unwrap().as_deref(), Some(path.as_path()));
		assert_eq!((tap.length(), Clip::open(&path).unwrap().length()), (Duration::ZERO, 100_000_000));
		// 前の記録を、上書きしない。
		assert!(tap.begin(&path, None).is_err());
	}
}
