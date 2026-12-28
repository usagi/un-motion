//! 1コマで光をためる時間。
//!
//! 長いと明るく写るが、動く手がぶれる。カメラの単位は 2 のべき乗の秒で、-6 なら 1/64 秒。

use std::time::{Duration, Instant};

use un_motion_interfaces::ImageFrame;

/// カメラが受け付ける長さと、いまの値。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Exposure {
	pub min: i32,
	pub max: i32,
	pub step: i32,
	pub value: i32,
	/// カメラが自分で決めているか。
	pub auto: bool,
	/// カメラに任せることができるか。
	pub can_auto: bool,
}

/// 対応していないカメラは `None`。
pub fn exposure(device_id: &str) -> anyhow::Result<Option<Exposure>> {
	let _guard = crate::ComGuard::new();
	Ok(Control::open(device_id)?.and_then(|c| c.exposure()))
}

/// 感度の範囲と、いまの値。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Gain {
	min: i32,
	max: i32,
	step: i32,
	usual: i32,
	value: i32,
	auto: bool,
}

#[cfg(windows)]
struct Control {
	exposure: windows::Win32::Media::DirectShow::IAMCameraControl,
	gain: Option<windows::Win32::Media::DirectShow::IAMVideoProcAmp>,
}

#[cfg(windows)]
impl Control {
	fn open(device_id: &str) -> anyhow::Result<Option<Self>> {
		use windows::Win32::Media::DirectShow::IBaseFilter;
		use windows::core::Interface;

		let entries = crate::directshow_device_monikers()?;
		let entry = crate::resolve_directshow_device_entry(&entries, device_id)?;
		let filter: IBaseFilter = unsafe { entry.moniker.BindToObject(None, None)? };
		Ok(filter.cast().ok().map(|exposure| Self {
			exposure,
			gain: filter.cast().ok(),
		}))
	}

	fn exposure(&self) -> Option<Exposure> {
		use windows::Win32::Media::DirectShow::{
			CameraControl_Exposure as KIND, CameraControl_Flags_Auto as AUTO, CameraControl_Flags_Manual as MANUAL,
		};

		let (mut min, mut max, mut step, mut usual, mut can, mut value, mut now) = (0, 0, 0, 0, 0, 0, 0);
		unsafe {
			self.exposure
				.GetRange(KIND.0, &mut min, &mut max, &mut step, &mut usual, &mut can)
				.ok()?;
			self.exposure.Get(KIND.0, &mut value, &mut now).ok()?;
		}
		// 自分では選べないカメラは、対応していないのと同じ。
		(can & MANUAL.0 != 0 && min < max).then_some(Exposure {
			min,
			max,
			step: step.max(1),
			value,
			auto: now & AUTO.0 != 0,
			can_auto: can & AUTO.0 != 0,
		})
	}

	fn gain(&self) -> Option<Gain> {
		use windows::Win32::Media::DirectShow::{
			VideoProcAmp_Flags_Auto as AUTO, VideoProcAmp_Flags_Manual as MANUAL, VideoProcAmp_Gain as KIND,
		};

		let control = self.gain.as_ref()?;
		let (mut min, mut max, mut step, mut usual, mut can, mut value, mut now) = (0, 0, 0, 0, 0, 0, 0);
		unsafe {
			control.GetRange(KIND.0, &mut min, &mut max, &mut step, &mut usual, &mut can).ok()?;
			control.Get(KIND.0, &mut value, &mut now).ok()?;
		}
		(can & MANUAL.0 != 0 && min < max).then_some(Gain {
			min,
			max,
			step: step.max(1),
			usual,
			value,
			auto: now & AUTO.0 != 0,
		})
	}

	fn set_exposure(&self, value: i32, auto: bool) -> anyhow::Result<()> {
		use windows::Win32::Media::DirectShow::{
			CameraControl_Exposure as KIND, CameraControl_Flags_Auto as AUTO, CameraControl_Flags_Manual as MANUAL,
		};

		// 任せる時も、先に値を戻しておく。
		unsafe { self.exposure.Set(KIND.0, value, MANUAL.0)? };
		if auto {
			unsafe { self.exposure.Set(KIND.0, value, AUTO.0)? };
		}
		Ok(())
	}

	fn set_gain(&self, value: i32, auto: bool) -> anyhow::Result<()> {
		use windows::Win32::Media::DirectShow::{
			VideoProcAmp_Flags_Auto as AUTO, VideoProcAmp_Flags_Manual as MANUAL, VideoProcAmp_Gain as KIND,
		};

		if let Some(control) = &self.gain {
			unsafe { control.Set(KIND.0, value, if auto { AUTO.0 } else { MANUAL.0 })? };
		}
		Ok(())
	}
}

#[cfg(not(windows))]
struct Control;

#[cfg(not(windows))]
impl Control {
	fn open(_device_id: &str) -> anyhow::Result<Option<Self>> {
		Ok(None)
	}
	fn exposure(&self) -> Option<Exposure> {
		None
	}
	fn gain(&self) -> Option<Gain> {
		None
	}
	fn set_exposure(&self, _value: i32, _auto: bool) -> anyhow::Result<()> {
		anyhow::bail!("exposure control needs Windows")
	}
	fn set_gain(&self, _value: i32, _auto: bool) -> anyhow::Result<()> {
		anyhow::bail!("gain control needs Windows")
	}
}

/// 明るさを合わせ直す間隔。変えた値が画像に出るまで待つ。
const TEND_EVERY: Duration = Duration::from_millis(250);

/// 光をためる長さを決めている間の、カメラ。
///
/// 多くのカメラは、長さを決めると感度も自動でなくなり、真っ暗になる。変える前の明るさに合うよう、感度をこちらで追う。
/// カメラの設定は閉じた後もほかのアプリに残るので、変える前の状態を覚え、手放す時に戻す。
pub(crate) struct Shutter {
	control: Control,
	/// 戻し終えるまで置く控え。
	note: Note,
	before: Exposure,
	/// 変える前の感度。
	gain: Option<Gain>,
	level: f32,
	/// 目指す明るさ。
	target: f32,
	tended: Instant,
}

impl Shutter {
	/// `bright` は、いまの画像の明るさ。
	pub(crate) fn hold(device_id: &str, value: i32, bright: f32) -> anyhow::Result<Self> {
		let control = Control::open(device_id)?;
		let read = control.and_then(|c| c.exposure().map(|e| (c, e)));
		let (control, now) = read.ok_or_else(|| anyhow::anyhow!("the camera has no exposure control"))?;
		let mut gain = control.gain();
		let note = Note::of(device_id);
		let before = now.before(now.nearest(value), note.exists());
		note.put();
		if before.auto
			&& !now.auto
			&& let Some(gain) = &mut gain
		{
			gain.value = gain.usual;
		}
		let mut shutter = Self {
			control,
			note,
			before,
			gain,
			level: gain.map_or(0.0, |g| g.share(g.value)),
			// 自動が間に合わない暗さや、まぶしさには合わせない。
			target: bright.clamp(40.0, 110.0),
			tended: Instant::now(),
		};
		shutter.set(value)?;
		Ok(shutter)
	}

	pub(crate) fn set(&mut self, value: i32) -> anyhow::Result<()> {
		self.control.set_exposure(self.before.nearest(value), false)
	}

	/// 感度を少しずつ合わせる。
	pub(crate) fn tend(&mut self, frame: &ImageFrame) -> anyhow::Result<()> {
		let Some(gain) = self.gain.filter(|_| self.tended.elapsed() >= TEND_EVERY) else {
			return Ok(());
		};
		self.tended = Instant::now();
		let before = gain.at(self.level);
		self.level = follow(self.level, brightness(frame), self.target, gain.slack());
		let value = gain.at(self.level);
		if value != before {
			self.control.set_gain(value, false)?;
		}
		Ok(())
	}
}

impl Drop for Shutter {
	fn drop(&mut self) {
		let gain = self.gain.map_or(Ok(()), |g| self.control.set_gain(g.value, g.auto));
		// 抜かれたカメラには戻せない。
		if let Err(error) = gain.and(self.control.set_exposure(self.before.value, self.before.auto)) {
			tracing::warn!(target: "un_motion_input_webcam_directshow", %error, "camera exposure could not be put back");
		} else {
			self.note.remove();
		}
	}
}

/// カメラを変えている間だけ置く、空のファイル。残っていれば、前に落ちて戻せていない。
struct Note(std::path::PathBuf);

impl Note {
	fn of(device_id: &str) -> Self {
		use std::hash::{Hash, Hasher};

		// 番号は変わるので、名前で分ける。
		let name = device_id.split_once(':').map_or(device_id, |(_, name)| name);
		let mut hash = std::hash::DefaultHasher::new();
		name.hash(&mut hash);
		Self(std::env::temp_dir().join(format!("un-motion-camera-{:016x}", hash.finish())))
	}

	fn exists(&self) -> bool {
		self.0.exists()
	}

	fn put(&self) {
		if let Err(error) = std::fs::write(&self.0, "") {
			tracing::warn!(target: "un_motion_input_webcam_directshow", %error, "a note about the camera could not be kept");
		}
	}

	fn remove(&self) {
		let _ = std::fs::remove_file(&self.0);
	}
}

/// 感度の割合を、明るさの足りない分だけ動かす。だいたい合っていれば、動かさない。
///
/// 使う感度がごく低い所に固まったカメラもあるので、歩幅は今の値に比例させる。
fn follow(level: f32, bright: f32, target: f32, slack: f32) -> f32 {
	let short = ((target - bright) / target).clamp(-1.0, 1.0);
	if short.abs() < slack {
		level
	} else {
		(level + 0.4 * short * (level + 0.02)).clamp(0.0, 1.0)
	}
}

/// 画像全体の明るさ (0〜255)。
pub(crate) fn brightness(frame: &ImageFrame) -> f32 {
	let (mut sum, mut count) = (0_u64, 0_u64);
	// 横にも縦にもそろわない間隔で、2千個ほど拾う。
	let every = (frame.data.len() / 3 / 2000) | 1;
	for pixel in frame.data.chunks_exact(3).step_by(every) {
		sum += u64::from(pixel[1]);
		count += 1;
	}
	sum as f32 / count.max(1) as f32
}

impl Gain {
	fn at(&self, level: f32) -> i32 {
		let steps = ((self.max - self.min) as f32 * level / self.step as f32).round() as i32;
		self.min + steps.min((self.max - self.min) / self.step) * self.step
	}

	/// ずれを許す幅。段の粗いカメラは1段で倍ほど変わるので、行き来しないように広く取る。
	fn slack(&self) -> f32 {
		if (self.max - self.min) / self.step < 20 { 0.35 } else { 0.1 }
	}

	fn share(&self, value: i32) -> f32 {
		(value - self.min) as f32 / (self.max - self.min) as f32
	}
}

impl Exposure {
	/// カメラが受け付ける、いちばん近い長さ。
	fn nearest(&self, value: i32) -> i32 {
		let steps = (f64::from(value.clamp(self.min, self.max) - self.min) / f64::from(self.step)).round() as i32;
		self.min + steps.min((self.max - self.min) / self.step) * self.step
	}

	/// `value` に変えた後で戻す状態。
	///
	/// 前に落ちて戻せず (`left`)、`value` のままなら、カメラに任せる。
	fn before(&self, value: i32, left: bool) -> Self {
		Self {
			auto: self.auto || left && self.can_auto && self.value == value,
			..*self
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_changed_exposure_goes_back_to_what_it_was() {
		let auto = Exposure {
			min: -13,
			max: 0,
			step: 1,
			value: -6,
			auto: true,
			can_auto: true,
		};
		assert_eq!(auto.before(-7, false), auto);
		let manual = Exposure { auto: false, ..auto };
		assert_eq!(manual.before(-7, true), manual);
		// 自分で決めた人の値は、同じ長さでも、そのまま残す。
		assert_eq!(manual.before(-6, false), manual);
		assert_eq!(manual.before(-6, true), auto);
		assert_eq!((auto.nearest(-20), auto.nearest(-7), auto.nearest(5)), (-13, -7, 0));
		assert_eq!(Exposure { step: 2, ..auto }.nearest(-8), -7);
	}

	#[test]
	fn the_gain_settles_at_the_brightness_from_before() {
		// 実カメラで測った、感度と明るさ (1/64 秒)。
		let seen = |gain: f32| {
			// 画像に出るのは255まで。
			let table = [
				(0.0, 3.2),
				(16.0, 4.2),
				(32.0, 6.0),
				(64.0, 21.4),
				(100.0, 33.5),
				(128.0, 41.5),
				(255.0, 69.5),
			];
			let i = table.iter().rposition(|(g, _)| *g <= gain).unwrap().min(table.len() - 2);
			let ((a, x), (b, y)) = (table[i], table[i + 1]);
			(x + (y - x) * (gain - a) / (b - a)).min(255.0)
		};
		let gain = Gain {
			min: 0,
			max: 1023,
			step: 1,
			usual: 0,
			value: 0,
			auto: false,
		};
		for (light, target) in [(1.0, 44.0), (3.0, 44.0), (6.0, 90.0), (0.2, 44.0), (12.0, 60.0)] {
			let mut level = 0.0;
			let mut last = [0; 8];
			for turn in 0..40 {
				last[turn % 8] = gain.at(level);
				level = follow(level, (seen(gain.at(level) as f32) * light).min(255.0), target, gain.slack());
			}
			assert!(last.iter().all(|g| *g == last[0]), "swings at {light}: {last:?}");
			let bright = seen(last[0] as f32) * light;
			assert!((bright / target - 1.0).abs() < 0.1 || last[0] == 1023, "{light}: {bright}");
		}
	}

	#[test]
	fn a_coarse_gain_does_not_swing() {
		let gain = Gain {
			min: 1,
			max: 8,
			step: 1,
			usual: 1,
			value: 1,
			auto: false,
		};
		for light in 4..60 {
			let (mut level, mut last) = (0.0, [0; 20]);
			for turn in 0..200 {
				last[turn % 20] = gain.at(level);
				level = follow(level, (gain.at(level) * light) as f32, 60.0, gain.slack());
			}
			assert!(last.iter().all(|g| *g == last[0]), "swings at {light}: {last:?}");
		}
	}

	#[test]
	#[ignore = "つながっているカメラの値を読む"]
	fn read_every_camera() {
		for device in crate::list_directshow_devices().unwrap() {
			let _guard = crate::ComGuard::new();
			let control = Control::open(&device.id).ok().flatten();
			println!("{}: {:?}", device.name, control.map(|c| (c.exposure(), c.gain())));
		}
	}
}
