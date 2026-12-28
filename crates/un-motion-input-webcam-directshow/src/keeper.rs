//! カメラを、読む側とは別のスレッドで開いておく。
//!
//! 設定を変えて読む側が作り直されても、同じカメラなら開いたまま渡す。画像が来なくなったら
//! 閉じて、また来るまで開き直す。カメラは、開いたスレッドだけが触る。

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use un_motion_interfaces::{ImageFrame, ImageInputSource};

use crate::exposure::{Shutter, brightness};
use crate::{DirectShowCaptureConfig, DirectShowWebcamBackend, WebcamCaptureBackend};

/// 開いているカメラ。
trait Camera {
	/// 次の画像を待つ。来なければ `None`。
	fn read(&mut self) -> anyhow::Result<Option<ImageFrame>>;
	fn fps(&self) -> Option<f32>;
	/// 光をためる長さを決める。`None` は、変える前に戻す。
	fn expose(&mut self, value: Option<i32>) -> anyhow::Result<()>;
}

#[derive(Clone, Copy)]
struct Timing {
	/// これだけ画像が来なければ、切れたとみなす。
	silent: Duration,
	/// 開けなかった時に、次に試すまで。
	retry: Duration,
	/// 読む側がいなくなってから、閉じるまで。
	keep: Duration,
}

const TIMING: Timing = Timing {
	silent: Duration::from_secs(3),
	retry: Duration::from_secs(1),
	keep: Duration::from_secs(2),
};

#[derive(Default)]
struct State {
	/// まだ読まれていない、最新の画像。
	frame: Option<ImageFrame>,
	fps: Option<f32>,
	/// 読む側がいなくなった時刻。いる間は `None`。
	left: Option<Instant>,
	quit: bool,
	/// 頼まれている、光をためる長さ。
	exposure: Option<i32>,
}

#[derive(Default)]
struct Shared(Mutex<State>, Condvar);

impl Shared {
	fn state(&self) -> MutexGuard<'_, State> {
		self.0.lock().unwrap()
	}

	/// 閉じる時なら `true`。その後は、誰も使い始めない。
	fn over(state: &mut State, keep: Duration) -> bool {
		state.quit |= state.left.is_some_and(|left| left.elapsed() >= keep);
		state.quit
	}

	/// 閉じる時が来なければ、`wait` だけ待つ。
	fn rest(&self, wait: Duration, keep: Duration) {
		let until = Instant::now() + wait;
		let mut state = self.state();
		while !Self::over(&mut state, keep) {
			let Some(wait) = until.checked_duration_since(Instant::now()) else {
				return;
			};
			state = self.1.wait_timeout(state, wait.min(keep)).unwrap().0;
		}
	}
}

fn run<C: Camera>(shared: &Shared, mut open: impl FnMut() -> anyhow::Result<C>, timing: Timing) {
	let mut camera: Option<(C, Instant)> = None;
	let mut exposure = None;
	let mut trouble = String::new();
	let mut sequence = 0;
	while !Shared::over(&mut shared.state(), timing.keep) {
		let Some((device, heard)) = &mut camera else {
			match open() {
				Ok(device) => {
					camera = Some((device, Instant::now()));
					exposure = None;
				}
				Err(error) => {
					// 同じ理由を毎回書かない。
					let text = error.to_string();
					if text != trouble {
						tracing::warn!(target: "un_motion_input_webcam_directshow", error = %text, "camera could not be opened; trying again");
						trouble = text;
					}
					shared.rest(timing.retry, timing.keep);
				}
			}
			continue;
		};
		let asked = Instant::now();
		match device.read() {
			Ok(Some(mut frame)) => {
				*heard = Instant::now();
				// 開き直しても、番号は戻さない。
				frame.metadata.sequence = sequence;
				sequence += 1;
				if !trouble.is_empty() {
					tracing::info!(target: "un_motion_input_webcam_directshow", "camera is delivering pictures again");
					trouble.clear();
				}
				let fps = device.fps();
				let mut state = shared.state();
				(state.frame, state.fps) = (Some(frame), fps);
				let asked = state.exposure;
				drop(state);
				// 開いたまま変える。画像が届いてからでないと、忘れるカメラがある。
				if asked != exposure {
					exposure = asked;
					if let Err(error) = device.expose(asked) {
						tracing::warn!(target: "un_motion_input_webcam_directshow", %error, "camera exposure could not be changed");
					}
				}
			}
			_ if heard.elapsed() >= timing.silent => {
				trouble = "camera went silent".into();
				tracing::warn!(target: "un_motion_input_webcam_directshow", "camera went silent; opening it again");
				camera = None;
			}
			// 待たずに戻って来た時は、空回りさせない。
			_ => shared.rest(Duration::from_millis(20).saturating_sub(asked.elapsed()), timing.keep),
		}
	}
}

type Key = (String, DirectShowCaptureConfig);

struct Entry {
	key: Key,
	shared: Arc<Shared>,
	thread: JoinHandle<()>,
}

/// 開いているカメラの一覧。
struct Keepers(Mutex<Vec<Entry>>);

impl Keepers {
	fn open<C: Camera>(
		&self,
		key: Key,
		exposure: Option<i32>,
		open: impl FnMut() -> anyhow::Result<C> + Send + 'static,
		timing: Timing,
	) -> anyhow::Result<SharedCamera> {
		let mut all = self.0.lock().unwrap();
		for entry in all.iter().filter(|e| e.key == key) {
			let mut state = entry.shared.state();
			if state.left.is_some() && !Shared::over(&mut state, timing.keep) {
				(state.left, state.frame) = (None, None);
				state.exposure = exposure;
				return Ok(SharedCamera(entry.shared.clone()));
			}
		}
		// 同じカメラを別の設定で開くこともあるので、使っていない物を先に閉じ切る。
		Self::close_idle(&mut all);
		let shared = Arc::<Shared>::default();
		shared.state().exposure = exposure;
		let kept = shared.clone();
		let thread = std::thread::Builder::new()
			.name("un-motion-camera".into())
			.spawn(move || run(&kept, open, timing))?;
		all.push(Entry {
			key,
			shared: shared.clone(),
			thread,
		});
		Ok(SharedCamera(shared))
	}

	fn close_idle(all: &mut Vec<Entry>) {
		for entry in all.extract_if(.., |e| e.shared.state().left.is_some()) {
			entry.shared.state().quit = true;
			entry.shared.1.notify_all();
			if entry.thread.join().is_err() {
				tracing::error!(target: "un_motion_input_webcam_directshow", "the camera thread failed");
			}
		}
	}
}

static KEEPERS: Keepers = Keepers(Mutex::new(Vec::new()));

/// 開いたままにしておくカメラの、読む側。手放しても、少しの間は開いている。
pub struct SharedCamera(Arc<Shared>);

impl SharedCamera {
	/// `device_id` のカメラを使う。開くのは別のスレッドなので、つながっていなくても失敗しない。
	///
	/// `exposure` は光をためる長さ。`None` ならカメラの設定に触れない。
	pub fn open(device_id: &str, config: DirectShowCaptureConfig, exposure: Option<i32>) -> anyhow::Result<Self> {
		let key = (device_id.trim().to_owned(), config);
		let (id, config) = key.clone();
		let mut name = None;
		KEEPERS.open(key, exposure, move || Device::open(&id, &config, &mut name), TIMING)
	}
}

/// 誰も使っていないカメラを、今すぐ閉じる。閉じ終わるまで待つ。
pub fn close_idle_cameras() {
	Keepers::close_idle(&mut KEEPERS.0.lock().unwrap());
}

impl ImageInputSource for SharedCamera {
	fn next_image_frame(&mut self) -> anyhow::Result<Option<ImageFrame>> {
		Ok(self.0.state().frame.take())
	}

	fn observed_source_fps(&self) -> Option<f32> {
		self.0.state().fps
	}
}

impl Drop for SharedCamera {
	fn drop(&mut self) {
		self.0.state().left = Some(Instant::now());
	}
}

struct Device {
	backend: DirectShowWebcamBackend,
	id: String,
	/// 露出を変える相手。番号がずれても、開いたのと同じカメラになるよう、名前を添える。
	target: String,
	first: Option<ImageFrame>,
	opened: Instant,
	/// 決めたい長さ。
	exposure: Option<i32>,
	shutter: Option<Shutter>,
}

impl Device {
	/// `name` は、前に開けたカメラの名前。番号は抜き差しで変わるので、2回目からは名前で探す。
	fn open(id: &str, config: &DirectShowCaptureConfig, name: &mut Option<String>) -> anyhow::Result<Self> {
		let mut backend = DirectShowWebcamBackend::with_capture_config(config.clone());
		let id = match name {
			None => id.to_owned(),
			Some(name) => {
				let found = backend.list_devices()?.into_iter().find(|d| d.name == *name);
				found.ok_or_else(|| anyhow::anyhow!("camera is not connected: {name}"))?.id
			}
		};
		let first = backend.capture_next_image(&id)?;
		if let Some(opened) = backend.active_device_name() {
			*name = Some(opened);
		}
		let number = id.split(':').next().unwrap_or_default();
		let target = name.as_ref().map_or_else(|| id.clone(), |name| format!("{number}:{name}"));
		Ok(Self {
			backend,
			id,
			target,
			first,
			opened: Instant::now(),
			exposure: None,
			shutter: None,
		})
	}
}

/// 開いてすぐのカメラは、まだ明るさが決まっていない。
const SETTLE: Duration = Duration::from_millis(1200);

impl Device {
	fn tend(&mut self, frame: &ImageFrame) -> anyhow::Result<()> {
		if let Some(shutter) = &mut self.shutter {
			return shutter.tend(frame);
		}
		if let Some(value) = self.exposure
			&& self.opened.elapsed() >= SETTLE
		{
			self.shutter = Some(Shutter::hold(&self.target, value, brightness(frame)).inspect_err(|_| self.exposure = None)?);
		}
		Ok(())
	}
}

impl Camera for Device {
	fn read(&mut self) -> anyhow::Result<Option<ImageFrame>> {
		let frame = match self.first.take() {
			Some(frame) => Some(frame),
			None => self.backend.capture_next_image(&self.id)?,
		};
		if let Some(frame) = &frame
			&& let Err(error) = self.tend(frame)
		{
			tracing::warn!(target: "un_motion_input_webcam_directshow", %error, "camera exposure could not be changed");
		}
		Ok(frame)
	}

	fn fps(&self) -> Option<f32> {
		self.backend.observed_source_fps()
	}

	fn expose(&mut self, value: Option<i32>) -> anyhow::Result<()> {
		self.exposure = value;
		match (value, &mut self.shutter) {
			(Some(value), Some(shutter)) => shutter.set(value)?,
			(Some(_), None) => {}
			(None, shutter) => *shutter = None,
		}
		Ok(())
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

	/// 抜き差しできる、にせのカメラ。
	#[derive(Clone, Default)]
	struct Plug(Arc<(AtomicBool, AtomicUsize, AtomicUsize, Mutex<Vec<Option<i32>>>)>);
	struct Fake(Plug);

	impl Plug {
		fn open(&self) -> anyhow::Result<Fake> {
			anyhow::ensure!(self.0.0.load(Ordering::SeqCst), "not connected");
			assert_eq!(self.0.2.fetch_add(1, Ordering::SeqCst), 0, "opened twice at once");
			self.0.1.fetch_add(1, Ordering::SeqCst);
			Ok(Fake(self.clone()))
		}
		fn set(&self, connected: bool) {
			self.0.0.store(connected, Ordering::SeqCst);
		}
		fn opened(&self) -> usize {
			self.0.1.load(Ordering::SeqCst)
		}
		fn is_open(&self) -> bool {
			self.0.2.load(Ordering::SeqCst) == 1
		}
	}
	impl Camera for Fake {
		fn read(&mut self) -> anyhow::Result<Option<ImageFrame>> {
			std::thread::sleep(Duration::from_millis(2));
			let image = || ImageFrame::new_rgb8(0, 1, "fake", 1, 1, vec![0u8; 3]).unwrap();
			Ok(self.0.0.0.load(Ordering::SeqCst).then(image))
		}
		fn fps(&self) -> Option<f32> {
			None
		}
		fn expose(&mut self, value: Option<i32>) -> anyhow::Result<()> {
			self.0.0.3.lock().unwrap().push(value);
			Ok(())
		}
	}
	impl Drop for Fake {
		fn drop(&mut self) {
			self.0.0.2.fetch_sub(1, Ordering::SeqCst);
		}
	}

	const QUICK: Timing = Timing {
		silent: Duration::from_millis(60),
		retry: Duration::from_millis(10),
		keep: Duration::from_millis(400),
	};

	fn wait(what: &str, mut done: impl FnMut() -> bool) {
		let start = Instant::now();
		while !done() {
			assert!(start.elapsed() < Duration::from_secs(5), "{what}");
			std::thread::sleep(Duration::from_millis(1));
		}
	}

	fn next(camera: &mut SharedCamera) -> u64 {
		let mut found = None;
		wait("a picture", || {
			found = camera.next_image_frame().unwrap();
			found.is_some()
		});
		found.unwrap().metadata.sequence
	}

	fn open(all: &Keepers, plug: &Plug, fps: u32) -> SharedCamera {
		open_with(all, plug, fps, None)
	}

	fn open_with(all: &Keepers, plug: &Plug, fps: u32, exposure: Option<i32>) -> SharedCamera {
		let plug = plug.clone();
		let key = ("fake".into(), DirectShowCaptureConfig::new(1, 1, fps));
		all.open(key, exposure, move || plug.open(), QUICK).unwrap()
	}

	#[test]
	fn an_unplugged_camera_comes_back() {
		let (all, plug) = (Keepers(Mutex::default()), Plug::default());
		// つながっていない時に始めても、挿せば動く。
		let mut camera = open(&all, &plug, 30);
		std::thread::sleep(Duration::from_millis(50));
		assert!(camera.next_image_frame().unwrap().is_none());
		plug.set(true);
		let before = next(&mut camera);
		plug.set(false);
		wait("closing", || !plug.is_open());
		let _ = camera.next_image_frame();
		assert!(camera.next_image_frame().unwrap().is_none());
		plug.set(true);
		assert!(next(&mut camera) > before);
		assert_eq!(plug.opened(), 2);
	}

	#[test]
	fn the_same_camera_stays_open_when_the_reader_is_replaced() {
		let (all, plug) = (Keepers(Mutex::default()), Plug::default());
		plug.set(true);
		let mut camera = open(&all, &plug, 30);
		let before = next(&mut camera);
		drop(camera);
		let mut camera = open(&all, &plug, 30);
		assert!(next(&mut camera) > before);
		assert_eq!(plug.opened(), 1);
		// 別の設定なら、前の物を閉じてから開く。
		drop(camera);
		let mut camera = open(&all, &plug, 60);
		next(&mut camera);
		assert_eq!((plug.opened(), all.0.lock().unwrap().len()), (2, 1));
	}

	#[test]
	fn the_exposure_changes_without_opening_the_camera_again() {
		let (all, plug) = (Keepers(Mutex::default()), Plug::default());
		let asked = |plug: &Plug| plug.0.3.lock().unwrap().clone();
		plug.set(true);
		for (exposure, count) in [(None, 0), (Some(-7), 1), (Some(-7), 1), (Some(-8), 2), (None, 3)] {
			let mut camera = open_with(&all, &plug, 30, exposure);
			next(&mut camera);
			next(&mut camera);
			wait("the exposure", || asked(&plug).len() == count);
		}
		assert_eq!(asked(&plug), [Some(-7), Some(-8), None]);
		assert_eq!(plug.opened(), 1);
		// 挿し直した時は、もう一度決める。
		let mut camera = open_with(&all, &plug, 30, Some(-7));
		next(&mut camera);
		plug.set(false);
		wait("closing", || !plug.is_open());
		plug.set(true);
		wait("the exposure again", || asked(&plug)[3..] == [Some(-7), Some(-7)]);
	}

	#[test]
	fn a_camera_nobody_reads_is_closed() {
		let (all, plug) = (Keepers(Mutex::default()), Plug::default());
		plug.set(true);
		let mut camera = open(&all, &plug, 30);
		next(&mut camera);
		drop(camera);
		wait("closing by itself", || !plug.is_open());
		let mut camera = open(&all, &plug, 30);
		next(&mut camera);
		// 使っている物は閉じない。
		Keepers::close_idle(&mut all.0.lock().unwrap());
		assert!(plug.is_open());
		drop(camera);
		Keepers::close_idle(&mut all.0.lock().unwrap());
		assert!(!plug.is_open());
	}
}
