//! 画像の認識を、カメラを読む流れとは別のスレッドで進める。
//!
//! 待っている画像は、いつも最新の1枚だけ。認識が追いつかない時は古い画像を飛ばすので、
//! 遅れがたまらない。

use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::JoinHandle;

use un_motion_interfaces::ImageFrame;

struct Slot<T> {
	next: Option<(ImageFrame, T)>,
	stop: bool,
}

type Shared<T> = (Mutex<Slot<T>>, Condvar);

/// 次の画像を待つ。終わりなら `None`。
fn wait_for_picture<T>(shared: &Shared<T>) -> Option<(ImageFrame, T)> {
	let mut slot = shared.0.lock().unwrap();
	loop {
		if slot.stop {
			return None;
		}
		if let Some(next) = slot.next.take() {
			return Some(next);
		}
		slot = shared.1.wait(slot).unwrap();
	}
}

/// `T` は画像に付けておく情報、`R` は認識の結果。
pub(crate) struct RecognitionWorker<T, R> {
	slot: Arc<Shared<T>>,
	results: mpsc::Receiver<anyhow::Result<(T, R)>>,
	threads: Vec<JoinHandle<()>>,
}

impl<T: Send + 'static, R: Send + 'static> RecognitionWorker<T, R> {
	/// 1枚を `first`、`second` の順に進める。`overlap` なら2つのスレッドに分け、`second` の間に
	/// 次の画像の `first` を始める。1枚にかかる時間は同じまま、毎秒の枚数が増える。
	pub(crate) fn spawn<M: Send + 'static>(
		mut first: impl FnMut(&ImageFrame) -> anyhow::Result<M> + Send + 'static,
		mut second: impl FnMut(&ImageFrame, M) -> anyhow::Result<R> + Send + 'static,
		overlap: bool,
	) -> anyhow::Result<Self> {
		let slot = Arc::new((
			Mutex::new(Slot {
				next: None::<(ImageFrame, T)>,
				stop: false,
			}),
			Condvar::new(),
		));
		let (tx, results) = mpsc::channel();
		let mut worker = Self {
			slot,
			results,
			threads: Vec::new(),
		};
		let mut finish = move |image: ImageFrame, tag, found: anyhow::Result<M>| {
			let read = found.and_then(|found| second(&image, found));
			tx.send(read.map(|r| (tag, r))).is_ok()
		};
		if overlap {
			// 間に画像をためない。`second` が空くまで `first` の側が待ち、その間に新しい画像へ置き換わる。
			let (pass, take) = mpsc::sync_channel::<(ImageFrame, T, anyhow::Result<M>)>(0);
			worker.run("un-motion-recognition-2", move |_| {
				while let Ok((image, tag, found)) = take.recv() {
					if !finish(image, tag, found) {
						return;
					}
				}
			})?;
			worker.run("un-motion-recognition", move |slot| {
				while let Some((image, tag)) = wait_for_picture(slot) {
					let found = first(&image);
					if pass.send((image, tag, found)).is_err() {
						return;
					}
				}
			})?;
		} else {
			worker.run("un-motion-recognition", move |slot| {
				while let Some((image, tag)) = wait_for_picture(slot) {
					let found = first(&image);
					if !finish(image, tag, found) {
						return;
					}
				}
			})?;
		}
		Ok(worker)
	}

	fn run(&mut self, name: &str, work: impl FnOnce(&Shared<T>) + Send + 'static) -> anyhow::Result<()> {
		let slot = self.slot.clone();
		self.threads
			.push(std::thread::Builder::new().name(name.into()).spawn(move || work(&slot))?);
		Ok(())
	}

	/// 次に認識する画像を置く。まだ始まっていない古い画像は、置き換わる。
	pub(crate) fn submit(&self, image: ImageFrame, tag: T) {
		self.slot.0.lock().unwrap().next = Some((image, tag));
		self.slot.1.notify_one();
	}

	/// 終わった認識を、古い順に1つ受け取る。
	pub(crate) fn poll(&self) -> anyhow::Result<Option<(T, R)>> {
		match self.results.try_recv() {
			Ok(result) => result.map(Some),
			Err(mpsc::TryRecvError::Empty) => Ok(None),
			Err(mpsc::TryRecvError::Disconnected) => anyhow::bail!("the recognition thread has stopped"),
		}
	}
}

impl<T, R> Drop for RecognitionWorker<T, R> {
	fn drop(&mut self) {
		if let Ok(mut slot) = self.slot.0.lock() {
			slot.stop = true;
		}
		self.slot.1.notify_one();
		for thread in self.threads.drain(..) {
			let _ = thread.join();
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::time::{Duration, Instant};

	fn image(sequence: u64) -> ImageFrame {
		ImageFrame::new_rgb8(sequence, sequence, "test", 1, 1, vec![0u8; 3]).unwrap()
	}

	fn wait<T: Send + 'static, R: Send + 'static>(worker: &RecognitionWorker<T, R>) -> anyhow::Result<(T, R)> {
		let start = Instant::now();
		while start.elapsed() < Duration::from_secs(5) {
			if let Some(found) = worker.poll()? {
				return Ok(found);
			}
			std::thread::yield_now();
		}
		anyhow::bail!("no result")
	}

	#[test]
	fn only_the_newest_waiting_picture_is_read() {
		let (started, begin) = mpsc::channel();
		let (go, gate) = mpsc::channel::<()>();
		let first = move |i: &ImageFrame| {
			started.send(()).unwrap();
			gate.recv().unwrap();
			Ok(i.metadata.sequence)
		};
		let worker = RecognitionWorker::spawn(first, |_, n| Ok(n), false).unwrap();
		worker.submit(image(1), "one");
		begin.recv().unwrap();
		worker.submit(image(2), "two");
		worker.submit(image(3), "three");
		go.send(()).unwrap();
		go.send(()).unwrap();
		assert_eq!(wait(&worker).unwrap(), ("one", 1));
		assert_eq!(wait(&worker).unwrap(), ("three", 3));
		assert!(worker.poll().unwrap().is_none());
	}

	#[test]
	fn the_next_picture_starts_while_the_last_one_finishes() {
		let (started, begin) = mpsc::channel();
		let (go, gate) = mpsc::channel::<()>();
		let first = move |i: &ImageFrame| {
			started.send(i.metadata.sequence).unwrap();
			Ok(i.metadata.sequence)
		};
		let second = move |i: &ImageFrame, n| {
			gate.recv().unwrap();
			assert_eq!(i.metadata.sequence, n);
			Ok(n * 10)
		};
		let worker = RecognitionWorker::spawn(first, second, true).unwrap();
		let soon = Duration::from_secs(5);
		worker.submit(image(1), "one");
		assert_eq!(begin.recv_timeout(soon).unwrap(), 1);
		worker.submit(image(2), "two");
		assert_eq!(begin.recv_timeout(soon).unwrap(), 2);
		// 2枚目は後半の空きを待っている。その間に来た3枚目は、4枚目に置き換わる。
		worker.submit(image(3), "three");
		worker.submit(image(4), "four");
		(0..3).for_each(|_| go.send(()).unwrap());
		for expected in [("one", 10), ("two", 20), ("four", 40)] {
			assert_eq!(wait(&worker).unwrap(), expected);
		}
	}

	#[test]
	fn failures_and_crashes_reach_the_reader() {
		for overlap in [false, true] {
			let worker = RecognitionWorker::spawn(|_| anyhow::bail!("bad picture"), |_, ()| Ok(()), overlap).unwrap();
			worker.submit(image(1), ());
			assert!(wait(&worker).unwrap_err().to_string().contains("bad picture"));

			let worker = RecognitionWorker::<_, ()>::spawn(
				|_| -> anyhow::Result<()> { panic!("expected by this test") },
				|_, _| Ok(()),
				overlap,
			)
			.unwrap();
			worker.submit(image(1), ());
			assert!(wait(&worker).unwrap_err().to_string().contains("stopped"));

			let worker = RecognitionWorker::<_, ()>::spawn(|_| Ok(()), |_, _| panic!("expected by this test"), overlap).unwrap();
			worker.submit(image(1), ());
			assert!(wait(&worker).unwrap_err().to_string().contains("stopped"));
		}
	}

	#[test]
	fn dropping_stops_the_threads() {
		for overlap in [false, true] {
			let alive = Arc::new(());
			let [a, b] = [alive.clone(), alive.clone()];
			let first = move |_: &ImageFrame| Ok(Arc::strong_count(&a));
			let second = move |_: &ImageFrame, n| Ok(n + Arc::strong_count(&b));
			let worker = RecognitionWorker::<(), usize>::spawn(first, second, overlap).unwrap();
			worker.submit(image(1), ());
			drop(worker);
			assert_eq!(Arc::strong_count(&alive), 1);
		}
	}
}
