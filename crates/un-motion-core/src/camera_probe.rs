//! Local acceptance probe. No images are written to disk. Reuse the exact
//! capture timeline for each inference limit, including camera delivery jitter.
use super::*;
use std::time::{Duration, Instant};
use un_motion_frame::{HumanoidBone, SampleState};
use un_motion_input_webcam_directshow::{DirectShowWebcamBackend, WebcamCaptureBackend, list_directshow_capture_formats};

#[test]
#[ignore = "Requires an explicitly selected local DirectShow camera"]
fn camera_stop_restart() -> anyhow::Result<()> {
	let name = std::env::var("UNM_PROBE_CAMERA")?;
	let fps = std::env::var("UNM_PROBE_FPS")?.parse()?;
	let mut first_sequences = Vec::new();
	for pass in 0..3 {
		let mut backend = DirectShowWebcamBackend::with_capture_config(DirectShowCaptureConfig::new(640, 480, fps));
		let id = backend
			.list_devices()?
			.into_iter()
			.find(|d| d.name == name)
			.context("camera missing")?
			.id;
		let start = Instant::now();
		let first = backend.capture_next_image(&id)?.context("startup timeout")?;
		first_sequences.push(first.metadata.sequence);
		let open_ms = start.elapsed().as_millis();
		let start = Instant::now();
		let cpu = cpu_ticks()?;
		let mut count = 0;
		while start.elapsed() < Duration::from_secs(3) {
			count += usize::from(backend.capture_next_image(&id)?.is_some());
		}
		let rate = count as f64 / start.elapsed().as_secs_f64();
		let used = (cpu_ticks()? - cpu) as f64 / 1e7 / start.elapsed().as_secs_f64();
		let start = Instant::now();
		drop(backend);
		let close_ms = start.elapsed().as_millis();
		let cpu = cpu_ticks()?;
		std::thread::sleep(Duration::from_secs(2));
		let idle = (cpu_ticks()? - cpu) as f64 / 2e7;
		println!("CYCLE {pass} open={open_ms} close={close_ms} fps={rate:.1} cpu={used:.3} idle={idle:.3} seq={first_sequences:?}");
	}
	assert!(first_sequences.windows(2).all(|s| s[0] == s[1]), "capture retained after drop");
	Ok(())
}

struct Replay {
	frames: Arc<Vec<ImageFrame>>,
	cursor: usize,
	start: Option<Instant>,
}
impl ImageInputSource for Replay {
	fn next_image_frame(&mut self) -> anyhow::Result<Option<ImageFrame>> {
		let Some(frame) = self.frames.get(self.cursor) else {
			return Ok(None);
		};
		let elapsed = self.start.get_or_insert_with(Instant::now).elapsed().as_nanos();
		if u128::from(frame.metadata.capture_timestamp_ns - self.frames[0].metadata.capture_timestamp_ns) > elapsed {
			return Ok(None);
		}
		self.cursor += 1;
		Ok(Some(frame.clone()))
	}
}

fn probe_config(fps: u32) -> crate::runtime_host::CoreMotionFrameStreamConfig {
	let mut config = crate::runtime_host::camera_probe_config();
	config.input_component = "webcam-directshow".into();
	config.input_fps = fps;
	config.media_pipe_post_process.arms_ik_enabled = true;
	config.media_pipe_post_process.hands_enabled = true;
	config.media_pipe_post_process.torso_enabled = true;
	config.media_pipe_post_process.head_enabled = true;
	config.media_pipe_post_process.face_pose_model = Some(crate::runtime_host::CoreFacePoseModelConfig {
		enabled: true,
		neutral_nose_drop_eye_mouth: 0.64,
	});
	config
}

// A single process remains resident between camera-only, live and stopped phases.
// EOF from the controller releases the device even if the panel was closed.
#[test]
#[ignore = "Manual camera isolation via stdin, no frame storage"]
fn camera_cursor_isolation() -> anyhow::Result<()> {
	use std::io::{BufRead, Write};
	use std::sync::mpsc;
	let name = std::env::var("UNM_PROBE_CAMERA")?;
	let fps: u32 = std::env::var("UNM_PROBE_FPS")?.parse()?;
	anyhow::ensure!((1..=120).contains(&fps));
	let (tx, rx) = mpsc::channel();
	std::thread::spawn(move || {
		for line in std::io::stdin().lock().lines().map_while(Result::ok) {
			if tx.send(line).is_err() {
				break;
			}
		}
	});
	loop {
		println!("ISOLATE stopped");
		std::io::stdout().flush()?;
		let Ok(mode) = rx.recv() else { break };
		if mode == "quit" {
			break;
		}
		anyhow::ensure!(matches!(mode.as_str(), "capture" | "live" | "limited"));
		let mut backend = DirectShowWebcamBackend::with_capture_config(DirectShowCaptureConfig::new(640, 480, fps));
		let id = backend
			.list_devices()?
			.into_iter()
			.find(|d| d.name == name)
			.context("camera missing")?
			.id;
		let mut input = SharedCamera::open(&id, DirectShowCaptureConfig::new(640, 480, fps), None)?;
		let mut step: Box<dyn FnMut() -> anyhow::Result<(u64, u64)>> = if mode == "capture" {
			Box::new(move || Ok((u64::from(input.next_image_frame()?.is_some()), 0)))
		} else {
			let mut config = probe_config(fps);
			config.device_id = id;
			config.media_pipe_inference_fps = (mode == "limited").then_some(45);
			let mut source = open_image_source(&config, input, "webcam-directshow:live".into(), "cursor probe")?;
			Box::new(move || {
				let count = &source.telemetry.atomics.raw_received;
				let before = count.load(Ordering::Relaxed);
				let emitted = source.next_frame()?.is_some();
				Ok((
					source.telemetry.atomics.raw_received.load(Ordering::Relaxed) - before,
					u64::from(emitted),
				))
			})
		};
		let start = Instant::now();
		loop {
			let (raw, estimated) = step()?;
			std::thread::sleep(Duration::from_millis(1));
			if if mode == "capture" { raw > 0 } else { estimated > 0 } {
				break;
			}
			anyhow::ensure!(start.elapsed() < Duration::from_secs(12), "no input");
		}
		println!("ISOLATE {mode}");
		std::io::stdout().flush()?;
		let start = Instant::now();
		let (mut raw, mut estimated) = (0u64, 0u64);
		while start.elapsed() < Duration::from_secs(120) {
			match rx.try_recv() {
				Ok(s) if s == "stop" => break,
				Ok(_) | Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
				Err(mpsc::TryRecvError::Empty) => {}
			}
			let (a, b) = step()?;
			if (a, b) == (0, 0) {
				std::thread::sleep(Duration::from_millis(1));
			}
			raw += a;
			estimated += b;
		}
		let t = start.elapsed().as_secs_f64();
		drop(step);
		println!("ISOLATE rates {:.2} {:.2}", raw as f64 / t, estimated as f64 / t);
	}
	Ok(())
}

#[test]
#[ignore = "Requires an explicitly selected DirectShow camera"]
fn camera_inference_comparison() -> anyhow::Result<()> {
	let device = std::env::var("UNM_PROBE_CAMERA")?;
	let fps: u32 = std::env::var("UNM_PROBE_FPS")?.parse()?;
	let seconds: u32 = std::env::var("UNM_PROBE_SECONDS")?.parse()?;
	assert!((1..=120).contains(&fps) && (2..=20).contains(&seconds));
	let mut backend = DirectShowWebcamBackend::with_capture_config(DirectShowCaptureConfig::new(640, 480, fps));
	let devices = backend.list_devices()?;
	let id = &devices.iter().find(|d| d.name == device).context("Camera not found")?.id;
	for format in list_directshow_capture_formats(id)? {
		if format.width == 640 && format.height == 480 {
			println!("MODE {}", format.native_label());
		}
	}
	let mut config = probe_config(fps);
	if std::env::var_os("UNM_PROBE_LIVE").is_some() {
		config.device_id = id.clone();
		let caps = if let Ok(cap) = std::env::var("UNM_PROBE_LIVE_CAP") {
			vec![cap.parse::<u32>()?]
		} else {
			vec![0, 60, 60, 0]
		};
		config.media_pipe_reuse_still_hands = std::env::var_os("UNM_PROBE_FULL_HANDS").is_none();
		for cap in caps {
			config.media_pipe_inference_fps = (cap != 0).then_some(cap);
			let input = SharedCamera::open(id, DirectShowCaptureConfig::new(640, 480, fps), None)?;
			let mut source = open_image_source(&config, input, "webcam-directshow:live".into(), "live probe")?;
			// The first frame also opens the camera, which may take more than a second.
			while source.next_frame()?.is_none() {
				std::thread::sleep(Duration::from_millis(1));
			}
			let warm = Instant::now();
			while warm.elapsed() < Duration::from_secs(1) {
				if source.next_frame()?.is_none() {
					std::thread::sleep(Duration::from_millis(1));
				}
			}
			let count = || source.telemetry.atomics.raw_received.load(Ordering::Relaxed);
			let before = count();
			let mut rows = Vec::new();
			println!("BEGIN {cap}");
			let cpu = cpu_ticks()?;
			let start = Instant::now();
			while start.elapsed() < Duration::from_secs(seconds.into()) {
				if let Some(f) = source.next_frame()? {
					let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos();
					rows.push((
						start.elapsed().as_secs_f64(),
						unix.saturating_sub(f.header.capture_timestamp_ns.into()) as f64 / 1e6,
					));
				} else {
					std::thread::sleep(Duration::from_millis(1));
				}
			}
			let elapsed = start.elapsed().as_secs_f64();
			let captured = source.telemetry.atomics.raw_received.load(Ordering::Relaxed) - before;
			println!("END {cap} {captured} {} {elapsed}", rows.len());
			assert!(!rows.is_empty());
			let used = (cpu_ticks()? - cpu) as f64 / 1e7 / elapsed;
			let mut ages: Vec<_> = rows.iter().map(|r| r.1).collect();
			ages.sort_by(f64::total_cmp);
			let p95 = ages[(ages.len() * 95).div_ceil(100) - 1];
			println!(
				"LIVE_COST {cap} cpu={used:.2} capture={:.1} output={:.1} p95={p95:.1}",
				captured as f64 / elapsed,
				rows.len() as f64 / elapsed
			);
			for (ts, age) in rows {
				println!("LIVE {ts} {age:.3}");
			}
		}
		return Ok(());
	}
	let mut images = Vec::new();
	for _ in 0..10 {
		backend.capture_next_image(id)?;
	}
	println!("READY {:?}", backend.active_format_label());
	let capture_cpu = cpu_ticks()?;
	let begin = Instant::now();
	while begin.elapsed().as_secs_f64() < seconds as f64 && images.len() < seconds as usize * 120 {
		if let Some(image) = backend.capture_next_image(id)? {
			assert_eq!((image.width, image.height), (640, 480));
			images.push(image);
		}
	}
	println!("CAPTURE {} {:?}", images.len(), backend.active_observed_fps());
	println!(
		"CAPTURE_CPU {:.3}",
		(cpu_ticks()? - capture_cpu) as f64 / 1e7 / begin.elapsed().as_secs_f64()
	);
	drop(backend);
	assert!(images.len() > 2);
	let first = images[0].metadata.capture_timestamp_ns;
	// Optional repeatable motion stimulus, independent of the operator's movement.
	// Translate RGB rows with edge replication. No resampling or disk I/O.
	if std::env::var_os("UNM_PROBE_SHIFT").is_some() {
		for image in &mut images {
			let t = (image.metadata.capture_timestamp_ns - first) as f64 * 1e-9;
			let dx = (38. * (t * std::f64::consts::TAU * 0.65).sin()).round() as i32;
			let n = dx.unsigned_abs() as usize * 3;
			assert_eq!(image.stride_bytes, image.width * 3);
			for row in Arc::make_mut(&mut image.data).chunks_exact_mut(image.stride_bytes as usize) {
				let tail = row.len() - n;
				if dx > 0 {
					row.copy_within(..tail, n);
					for k in 3..n {
						row[k] = row[k % 3];
					}
				} else if dx < 0 {
					row.copy_within(n.., 0);
					for k in tail..row.len() {
						row[k] = row[k - 3];
					}
				}
			}
		}
	}
	let span = images.last().unwrap().metadata.capture_timestamp_ns - first;
	for pair in images.windows(2) {
		assert!(pair[1].metadata.capture_timestamp_ns >= pair[0].metadata.capture_timestamp_ns);
	}
	for image in &images {
		println!("INPUT {}", image.metadata.capture_timestamp_ns - first);
	}
	let images = Arc::new(images);
	let head_check = std::env::var_os("UNM_PROBE_HEAD").is_some();
	let limits = [if head_check && fps > 60 { Some(60) } else { None }, Some(60), Some(60), None];
	// Interactive single-action checks need only one pass. Leave the benchmark unchanged.
	let runs = if std::env::var_os("UNM_PROBE_SINGLE_PASS").is_some() {
		1
	} else {
		limits.len()
	};
	let budget = std::env::var_os("UNM_PROBE_BUDGET").is_some();
	let cases = if budget {
		vec![
			(None, None),
			(None, Some(60)),
			(None, Some(45)),
			(None, Some(30)),
			(Some(1), None),
			(Some(1), Some(60)),
			(None, None),
		]
	} else {
		limits[..runs].iter().map(|&limit| (None, limit)).collect()
	};
	for (threads, limit) in cases {
		config.media_pipe_num_threads = threads;
		config.media_pipe_inference_fps = limit;
		let replay = Replay {
			frames: images.clone(),
			cursor: 0,
			start: None,
		};
		let mut source = open_image_source(&config, replay, "webcam-directshow:probe".into(), "camera probe")?;
		let cap = limit.unwrap_or(0);
		let mut rows = Vec::new();
		println!("BEGIN {cap}");
		let cpu_start = cpu_ticks()?;
		let now = Instant::now();
		while now.elapsed() < Duration::from_nanos(span) + Duration::from_millis(120) {
			if let Some(f) = source.next_frame()? {
				let ts = f.header.capture_timestamp_ns - first;
				if head_check {
					let source = f
						.metadata
						.notes
						.iter()
						.find(|n| n.starts_with("mediapipe.quality"))
						.and_then(|n| n.split_whitespace().nth(1))
						.unwrap_or("-");
					println!("SOURCE {ts} {source}");
				}
				let age = now.elapsed().as_secs_f64() * 1000. - ts as f64 / 1e6;
				let q = [
					HumanoidBone::Head,
					HumanoidBone::LeftUpperArm,
					HumanoidBone::RightUpperArm,
					HumanoidBone::LeftLowerArm,
					HumanoidBone::RightLowerArm,
				]
				.map(|bone| {
					f.body
						.as_ref()?
						.humanoid
						.as_ref()?
						.bones
						.iter()
						.find(|s| s.bone == bone && s.state == SampleState::Valid)?
						.transform
						.rotation
						.as_ref()
						.map(|r| [r.x, r.y, r.z, r.w])
				})
				.map(|r| r.unwrap_or([f32::NAN; 4]));
				rows.push((ts, age, q));
			} else {
				std::thread::sleep(Duration::from_millis(1));
			}
		}
		println!("PROCESS_CPU_TICKS {}", cpu_ticks()? - cpu_start);
		println!("END {cap} {} {}", source.input.cursor, rows.len());
		assert_eq!(source.input.cursor, images.len());
		assert!(!rows.is_empty());
		if budget {
			let cpu = (cpu_ticks()? - cpu_start) as f64 / 1e7 / now.elapsed().as_secs_f64();
			let fps = rows.len() as f64 * 1e9 / span as f64;
			let head = rows.iter().filter(|r| r.2[0][0].is_finite()).count();
			rows.sort_by(|a, b| a.1.total_cmp(&b.1));
			let p95 = rows[(rows.len() * 95).div_ceil(100) - 1].1;
			drop(source);
			let idle = cpu_ticks()?;
			std::thread::sleep(Duration::from_secs(1));
			println!(
				"BUDGET {threads:?} {cap} cpu={cpu:.2} fps={fps:.1} head={head} p95={p95:.1} idle={:.3}",
				(cpu_ticks()? - idle) as f64 / 1e7
			);
			continue;
		}
		for (ts, age, q) in rows {
			println!("BONE {ts} {age:.3} {q:?}");
		}
	}
	Ok(())
}

// Keep only arm evidence, never pixels or face landmarks. Opt in because
// printing per observation changes the timing of the latency benchmark.
pub(super) fn trace_arms(native: &NativeMediaPipeOutput, frame: &UNMotionFrame) {
	if std::env::var_os("UNM_PROBE_ARM_TRACE").is_none() {
		return;
	}
	let p = &native.pose;
	// Always the left hand first, also when only one is seen.
	let hands = [0, 1].map(|side| {
		let seen = native.hands.hands.iter().take(native.hands.hand_count as usize);
		seen.into_iter()
			.find(|h| h.handedness_is_right == side)
			.copied()
			.unwrap_or_default()
	});
	let mut data = Vec::with_capacity(64);
	for i in 11..=16 {
		let a = p.landmarks[i];
		let w = p.world_landmarks[i];
		data.extend([a.x, a.y, a.z, a.visibility, a.presence, w.x, w.y, w.z]);
	}
	for hand in &hands {
		let pt = hand.landmarks[0];
		data.extend([hand.landmark_count as f32, pt.x, pt.y, hand.handedness_is_right as f32]);
	}
	if std::env::var_os("UNM_PROBE_HAND_POINTS").is_some() {
		for hand in &hands {
			data.extend([hand.world_landmark_count as f32, hand.handedness_score, hand.confidence]);
			for pt in hand
				.landmarks
				.iter()
				.take(hand.landmark_count as usize)
				.chain(hand.world_landmarks.iter().take(hand.world_landmark_count as usize))
			{
				data.extend([pt.x, pt.y, pt.z]);
			}
		}
	}
	let quality = frame
		.metadata
		.notes
		.iter()
		.find(|note| note.starts_with("mediapipe.quality"))
		.map(String::as_str)
		.unwrap_or("-");
	println!(
		"ARM {} {} {} {:?} {}",
		frame.header.capture_timestamp_ns, p.landmark_count, p.world_landmark_count, data, quality
	);
}

fn cpu_ticks() -> anyhow::Result<u64> {
	use windows::Win32::{
		Foundation::FILETIME,
		System::Threading::{GetCurrentProcess, GetProcessTimes},
	};
	let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
	// SAFETY: current process pseudo-handle and four distinct writable FILETIMEs.
	unsafe {
		GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user)?;
	}
	let ticks = |v: FILETIME| (u64::from(v.dwHighDateTime) << 32) | u64::from(v.dwLowDateTime);
	Ok(ticks(kernel) + ticks(user))
}

/// 止まった手の計算を省いた時と、毎回計算した時を、同じ画像で比べる。画像は残さない。
/// `UNM_PROBE_CAMERA` が無ければ、`tests/pose` の写真をゆらして使う。
#[test]
#[ignore = "Uses a camera or takes a while"]
fn still_hands_comparison() -> anyhow::Result<()> {
	use un_motion_mediapipe_native::{Effort, NativeHand, NativeMediaPipeImageEngine, NativeMediaPipeOutput, Parts};
	let engines = || {
		[false, true].map(|reuse_still_hands| {
			let effort = Effort {
				together: false,
				reuse_still_hands,
			};
			let parts = Parts { face: false, hands: true };
			NativeMediaPipeImageEngine::new(parts, effort).into_stages()
		})
	};
	let hand = |o: &NativeMediaPipeOutput, right: u8| -> Option<NativeHand> {
		let hands = &o.hands.hands[..o.hands.hand_count as usize];
		hands.iter().find(|h| h.handedness_is_right == right).copied()
	};
	// 手の大きさ(手首から中指の付け根)を 1 とした、指先と関節のずれ。
	let gap = |a: &NativeHand, b: &NativeHand, (w, h): (f32, f32)| {
		let far = |a: &un_motion_mediapipe_native::NativeLandmark, b: &un_motion_mediapipe_native::NativeLandmark| {
			((a.x - b.x) * w).hypot((a.y - b.y) * h)
		};
		let size = far(&a.landmarks[0], &a.landmarks[9]).max(1.);
		let points = a.landmarks.iter().zip(&b.landmarks);
		points.map(|(a, b)| far(a, b) / size).fold(0., f32::max)
	};
	let show = |name: &str, frames: &mut dyn FnMut() -> anyhow::Result<Option<un_motion_interfaces::ImageFrame>>| -> anyhow::Result<()> {
		let mut engines = engines();
		let mut before: [[Option<NativeHand>; 2]; 2] = Default::default();
		let (mut count, mut ms, mut reused, mut found, mut only_one) = (0, [0.; 2], 0, [0; 2], 0);
		let (mut gaps, mut steps) = (vec![], vec![]);
		while let Some(image) = frames()? {
			let size = (image.width as f32, image.height as f32);
			let mut now: [[Option<NativeHand>; 2]; 2] = Default::default();
			for (i, (body, details)) in engines.iter_mut().enumerate() {
				let seen = body.read(&image)?;
				let start = Instant::now();
				let out = details.read(&image, seen)?;
				ms[i] += start.elapsed().as_secs_f64() * 1e3;
				now[i] = [0, 1].map(|right| hand(&out, right));
			}
			count += 1;
			for side in 0..2 {
				let (full, thin) = (now[0][side], now[1][side]);
				found[0] += usize::from(full.is_some());
				found[1] += usize::from(thin.is_some());
				only_one += usize::from(full.is_some() != thin.is_some());
				if let (Some(full), Some(thin)) = (full, thin) {
					let same = before[1][side].is_some_and(|b| b.landmarks == thin.landmarks);
					reused += usize::from(same);
					if same {
						gaps.push(gap(&full, &thin, size));
						if let Some(b) = before[0][side] {
							steps.push(gap(&full, &b, size));
						}
					}
				}
			}
			before = now;
		}
		let at = |v: &mut Vec<f32>, q: usize| {
			v.sort_by(f32::total_cmp);
			v.get((v.len() * q / 100).min(v.len().saturating_sub(1))).copied().unwrap_or(0.)
		};
		println!(
			"{name}: {count} frames, hands {found:?} (only one {only_one}), reused {reused} | ms/frame {:.2} -> {:.2} | gap median {:.3} P95 {:.3} max {:.3} | natural step median {:.3} P95 {:.3}",
			ms[0] / count as f64,
			ms[1] / count as f64,
			at(&mut gaps, 50),
			at(&mut gaps, 95),
			at(&mut gaps, 100),
			at(&mut steps, 50),
			at(&mut steps, 95),
		);
		Ok(())
	};
	if let Ok(device) = std::env::var("UNM_PROBE_CAMERA") {
		let mut backend = DirectShowWebcamBackend::with_capture_config(DirectShowCaptureConfig::new(640, 480, 30));
		let id = backend
			.list_devices()?
			.into_iter()
			.find(|d| d.name == device)
			.context("Camera not found")?
			.id;
		for _ in 0..10 {
			backend.capture_next_image(&id)?;
		}
		for round in 0..4 {
			let start = Instant::now();
			show(&format!("camera {round}"), &mut || {
				while start.elapsed() < Duration::from_secs(8) {
					if let Some(image) = backend.capture_next_image(&id)? {
						return Ok(Some(image));
					}
				}
				Ok(None)
			})?;
		}
		return Ok(());
	}
	for (picture, name) in ["7", "3", "10"]
		.into_iter()
		.flat_map(|p| ["still", "noise", "slow", "fast"].map(|n| (p, n)))
	{
		let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../tests/pose/pose-{picture}.png"));
		let base = image::open(path)?.resize(640, 640, image::imageops::FilterType::Triangle).to_rgb8();
		let (w, h) = base.dimensions();
		let (mut n, mut seed) = (0u64, 1u32);
		show(&format!("{picture} {name}"), &mut || {
			n += 1;
			if n > 60 {
				return Ok(None);
			}
			let t = n as f32 / 30.;
			// slow は毎秒 6 画素、fast は最大で毎秒約 240 画素。
			let dx = match name {
				"slow" => t * 6.,
				"fast" => 38. * (t * std::f32::consts::TAU).sin(),
				_ => 0.,
			};
			let mut out = vec![0u8; (w * h * 3) as usize];
			for (i, v) in out.iter_mut().enumerate() {
				let (x, y, c) = (i as u32 / 3 % w, i as u32 / 3 / w, i % 3);
				let at = (x as f32 - dx).clamp(0., (w - 1) as f32);
				let (a, k) = (at as u32, at.fract());
				let read = |x: u32| f32::from(base.get_pixel(x.min(w - 1), y).0[c]);
				seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
				let noise = if name == "still" {
					0.
				} else {
					(seed >> 16) as f32 / 65536. * 16. - 8.
				};
				*v = (read(a) * (1. - k) + read(a + 1) * k + noise).clamp(0., 255.) as u8;
			}
			Ok(Some(un_motion_interfaces::ImageFrame::new_rgb8(
				n,
				n * 33_333_333,
				"probe",
				w,
				h,
				out,
			)?))
		})?;
	}
	Ok(())
}

/// 設定を変えた時と同じく、毎回新しいスレッドで開き直しても、カメラが届くこと。
#[test]
#[ignore = "Requires an explicitly selected DirectShow camera"]
fn the_camera_comes_back_after_reopening() -> anyhow::Result<()> {
	let device = std::env::var("UNM_PROBE_CAMERA")?;
	for round in 0..4 {
		let device = device.clone();
		let (raw, found) = std::thread::spawn(move || -> anyhow::Result<(u64, u64)> {
			let mut config = probe_config(60);
			config.device_id = device.clone();
			let input = SharedCamera::open(&device, DirectShowCaptureConfig::new(640, 480, 60), None)?;
			let mut source = open_image_source(&config, input, "webcam-directshow:live".into(), "reopen probe")?;
			let (start, mut found) = (Instant::now(), 0);
			while start.elapsed() < Duration::from_secs(4) {
				if source.next_frame()?.is_some() {
					found += 1;
				} else {
					std::thread::sleep(Duration::from_millis(1));
				}
			}
			Ok((source.telemetry.atomics.raw_received.load(Ordering::Relaxed), found))
		})
		.join()
		.unwrap()?;
		println!("REOPEN {round} captured {raw} tracked {found}");
		assert!(raw > 60 && found > 60, "round {round}");
	}
	Ok(())
}

/// 光をためる長さが実際に変わり、終われば元に戻ること。写り方の数値も出す。画像は残さない。
#[test]
#[ignore = "Requires an explicitly selected DirectShow camera"]
fn the_exposure_changes_and_goes_back() -> anyhow::Result<()> {
	use un_motion_input_webcam_directshow::{close_idle_cameras, exposure};
	let device = std::env::var("UNM_PROBE_CAMERA")?;
	let before = exposure(&device)?.context("no exposure control")?;
	println!("BEFORE {before:?}");
	let mut config = probe_config(60);
	config.device_id = device.clone();
	for value in [None, Some(-5), Some(-7), Some(-9), None] {
		let input = SharedCamera::open(&device, DirectShowCaptureConfig::new(640, 480, 60), value)?;
		let mut source = open_image_source(&config, input, "webcam-directshow:live".into(), "exposure probe")?;
		let start = Instant::now();
		while start.elapsed() < Duration::from_secs(8) {
			if source.next_frame()?.is_none() {
				std::thread::sleep(Duration::from_millis(1));
			}
		}
		println!("{value:?} -> {:?}", exposure(&device)?);
		println!("   {}", source.care.as_ref().context("care")?.describe());
	}
	close_idle_cameras();
	let after = exposure(&device)?.context("no exposure control")?;
	println!("AFTER {after:?}");
	assert_eq!(after.auto, before.auto);
	assert_eq!(after.value, before.value);
	Ok(())
}
