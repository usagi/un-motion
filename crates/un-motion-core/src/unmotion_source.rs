//! Capturer の正式経路における Source/Engine 境界。
//!
//! この module は入力ごとの詳細を `UNMotionFrame` に正規化する。MediaPipe Native は
//! `ImageFrame -> Native output -> MediaPipePostProcessor -> UNMotionFrame`、VMC /
//! iFacialMocap は protocol decode -> `UNMotionFrame` として扱う。下流の Modifier /
//! Output は MediaPipe raw output や protocol 固有 frame を直接見ない。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use std::sync::atomic::Ordering;
use tracing::{info, warn};
use un_motion_engine_mediapipe_post_process::{
	FacePoseModelConfig, MediaPipePostProcessConfig, MediaPipePostProcessRules, MediaPipePostProcessor, face_scores,
};
use un_motion_frame::UNMotionFrame;
use un_motion_input_file_image::{FileImageEmissionMode, FileImageInputConfig, FileImageInputSource};
use un_motion_input_file_video::{FileVideoInputConfig, FileVideoInputSource};
use un_motion_input_webcam_directshow::{DirectShowCaptureConfig, SharedCamera};
use un_motion_interfaces::{ImageFrame, ImageInputSource, ImageResizeOptions, PixelFormat, ResizeAxis, RgbaColor};
use un_motion_mediapipe_native::{Effort, LiveInferencePacer, NativeMediaPipeImageEngine, NativeMediaPipeOutput, Parts};

use un_motion_runtime::{MotionFrameSource, Play, ReplaySource, SourceTelemetryHandle};

use crate::camera_care::CameraCare;
use crate::recognition_worker::RecognitionWorker;
use crate::runtime_host::{CoreMediaPipePostProcessSettings, CoreMotionFrameStreamConfig, CoreUnmotionResizeConfig};

pub(crate) fn open_motion_frame_source(config: &CoreMotionFrameStreamConfig) -> anyhow::Result<Option<CoreMotionFrameSource>> {
	// VMC 受信エンジンに分岐。profile の `runtime_engine` が `"vmc"` の場合は
	// VMC/UDP を listen し、OSC frame を UNMotionFrame に正規化する。
	if config.runtime_engine == "vmc" {
		return open_vmc_receive_source(config).map(Some);
	}

	// iFacialMocap 受信エンジンに分岐。profile の `runtime_engine` が
	// `"ifacialmocap"` の場合は UDP listen し、iFacialMocap テキストプロトコルを
	// UNMotionFrame に正規化する。
	if config.runtime_engine == "ifacialmocap" {
		return open_ifacialmocap_receive_source(config).map(Some);
	}

	if config.runtime_engine != "mediapipe-native" {
		info!(
			target: "un_motion_core::unmotion_source",
			runtime_engine = %config.runtime_engine,
			profile_stream_id = %config.profile_stream_id,
			"runtime_engine is not mediapipe-native; skip native MediaPipe source open",
		);
		return Ok(None);
	}

	info!(
		target: "un_motion_core::unmotion_source",
		input_component = %config.input_component,
		profile_stream_id = %config.profile_stream_id,
		device_id = %config.device_id,
		input_width = ?config.input_width,
		input_height = ?config.input_height,
		input_fps = config.input_fps,
		"opening MediaPipe Native source",
	);
	match config.input_component.as_str() {
		"file-image" => open_file_image_source(config),
		"file-video" => open_file_video_source(config),
		"file-motion" => open_replay_source(config),
		"webcam-directshow" => open_directshow_source(config),
		// 前の版の設定に残っていることがある。カメラ入力は DirectShow だけなので、理由を伝えて止める。
		"webcam-nokhwa" | "webcam-mediafoundation" => {
			anyhow::bail!("MediaFoundation camera input is not supported; use DirectShow")
		}
		_ => Ok(None),
	}
}

/// VMC 受信エンジンの組み立て。
///
/// listen address は profile の **専用フィールド** `runtime_selection.vmc_receive_listen_addr`
/// から取得する (例: `0.0.0.0:39539`)。未指定なら既定値 `0.0.0.0:39539` (VMC 標準
/// ポート) を使う。
///
/// VMC 専用 listen address と MediaPipe webcam 用 device id のフィールド責務を
/// 分離している。Engine Type の変更 (例: webcam → VMC) が同一プロファイル内で発生
/// しても、各 Engine の固有設定が混ざらないようにする。
fn open_vmc_receive_source(config: &CoreMotionFrameStreamConfig) -> anyhow::Result<CoreMotionFrameSource> {
	let listen_addr_str = config.vmc_receive_listen_addr.as_deref().unwrap_or("0.0.0.0:39539");
	let listen_addr: std::net::SocketAddr = listen_addr_str
		.parse()
		.with_context(|| format!("invalid VMC receive listen address: {listen_addr_str}"))?;
	info!(
		target: "un_motion_core::unmotion_source",
		profile_stream_id = %config.profile_stream_id,
		listen_addr = %listen_addr,
		"opening VMC receive source (MotionFrameSource trait via VmcUnmotionSource)",
	);
	let source_id = format!("vmc-receive:{}", config.profile_stream_id);
	let source = un_motion_runtime::VmcUnmotionSource::bind(source_id, listen_addr)
		.with_context(|| format!("VMC receive engine bind failed at {listen_addr}"))?;
	Ok(CoreMotionFrameSource::VmcReceive(Box::new(source)))
}

/// iFacialMocap 受信エンジン (UDP listen) の組み立て。
///
/// listen address は profile の専用フィールド
/// `runtime_selection.ifacialmocap_receive_listen_addr` から取得する
/// (例: `0.0.0.0:49983`)。未指定なら iFacialMocap UDP デフォルトポート 49983 を使う。
///
/// `engine_type = "ifacialmocap"` のときに `open_motion_frame_source` から呼ばれる。
/// VMC 受信エンジンと同様、protocol 固有 frame をここで `UNMotionFrame` に正規化し、
/// 下流は Modifier → Output の正式経路だけを扱う。
fn open_ifacialmocap_receive_source(config: &CoreMotionFrameStreamConfig) -> anyhow::Result<CoreMotionFrameSource> {
	let listen_addr_str = config.ifacialmocap_receive_listen_addr.as_deref().unwrap_or("0.0.0.0:49983");
	let listen_addr: std::net::SocketAddr = listen_addr_str
		.parse()
		.with_context(|| format!("invalid iFacialMocap receive listen address: {listen_addr_str}"))?;
	info!(
		target: "un_motion_core::unmotion_source",
		profile_stream_id = %config.profile_stream_id,
		listen_addr = %listen_addr,
		"opening iFacialMocap receive source (MotionFrameSource trait via IfacialMocapUnmotionSource)",
	);
	let source_id = format!("ifacialmocap-receive:{}", config.profile_stream_id);
	let source = un_motion_runtime::IfacialMocapUnmotionSource::bind(source_id, listen_addr)
		.with_context(|| format!("iFacialMocap receive engine bind failed at {listen_addr}"))?;
	Ok(CoreMotionFrameSource::IfacialMocapReceive(Box::new(source)))
}

pub(crate) enum CoreMotionFrameSource {
	FileImage(Box<CoreImageMotionFrameSource<FileImageInputSource>>),
	FileVideo(Box<CoreImageMotionFrameSource<FileVideoInputSource>>),
	DirectShow(Box<CoreImageMotionFrameSource<SharedCamera>>),
	/// VMC/UDP 受信エンジン (`UNMotionFrame` を直接生成し Modifier →
	/// [UNMF/Z, VMC/UDP] に流すコンバータ用)。
	VmcReceive(Box<un_motion_runtime::VmcUnmotionSource>),
	/// iFacialMocap UDP 受信エンジン (face / eye / blendshape を `UNMotionFrame` に直接変換)。
	IfacialMocapReceive(Box<un_motion_runtime::IfacialMocapUnmotionSource>),
	/// 録った動き。
	Replay(Box<un_motion_runtime::ReplaySource>),
}

impl MotionFrameSource for CoreMotionFrameSource {
	fn next_frame(&mut self) -> anyhow::Result<Option<UNMotionFrame>> {
		match self {
			Self::FileImage(source) => source.next_frame(),
			Self::FileVideo(source) => source.next_frame(),
			Self::DirectShow(source) => source.next_frame(),
			Self::VmcReceive(source) => source.next_frame(),
			Self::IfacialMocapReceive(source) => source.next_frame(),
			Self::Replay(source) => source.next_frame(),
		}
	}

	fn telemetry_handle(&self) -> Option<un_motion_runtime::SourceTelemetryHandle> {
		// 各 source が露出するロックフリー atomic counter を Capturer の runtime loop が
		// `runtime_snapshot` 直前に `load(Relaxed)` し、アプリの窓側で Δcount/Δt として
		// FPS 表示に使う。VMC / iFacialMocap の受信エンジンに加えて、MediaPipe Native
		// 系 (FileImage / FileVideo / DirectShow) もハンドルを露出する。
		match self {
			Self::FileImage(source) => MotionFrameSource::telemetry_handle(source.as_ref()),
			Self::FileVideo(source) => MotionFrameSource::telemetry_handle(source.as_ref()),
			Self::DirectShow(source) => MotionFrameSource::telemetry_handle(source.as_ref()),
			Self::VmcReceive(source) => MotionFrameSource::telemetry_handle(source.as_ref()),
			Self::IfacialMocapReceive(source) => MotionFrameSource::telemetry_handle(source.as_ref()),
			Self::Replay(source) => source.telemetry_handle(),
		}
	}
}

pub(crate) struct CoreImageMotionFrameSource<I> {
	input: I,
	recognition: RecognitionWorker<SubmittedImageFrame, Box<NativeMediaPipeOutput>>,
	post_processor: MediaPipePostProcessor,
	post_process_component: String,
	input_component: String,
	input_denoise_mode: InputDenoiseMode,
	input_denoise_temporal_iir_hz: f64,
	input_denoise_state: InputDenoiseState,
	runtime_engine: String,
	inference_pacer: LiveInferencePacer,
	/// Capturer 内のロックフリーテレメトリ。`next_frame()` 呼出毎にカメラ/ファイル
	/// 由来 1 サンプル受信、Engine 推論 1 結果出力としてカウンタを +1 する。
	/// アプリの窓側でこの差分を周期サンプリングし Capturers 一覧の Src FPS 表示に使う。
	telemetry: SourceTelemetryHandle,
	/// カメラの時だけ、写り方を見る。
	care: Option<CameraCare>,
	asked_fps: f32,
}

#[derive(Clone, Debug)]
struct SubmittedImageFrame {
	sequence: u64,
	capture_timestamp_ns: u64,
	width: u32,
	height: u32,
	source_label: Option<String>,
	debug_input_image_path: Option<String>,
}

impl SubmittedImageFrame {
	fn from_image(image: &ImageFrame, debug_input_image_path: Option<String>) -> Self {
		Self {
			sequence: image.metadata.sequence,
			capture_timestamp_ns: image.metadata.capture_timestamp_ns,
			width: image.width,
			height: image.height,
			source_label: image.metadata.source_label.clone(),
			debug_input_image_path,
		}
	}
}

impl<I> MotionFrameSource for CoreImageMotionFrameSource<I>
where
	I: ImageInputSource + Send + 'static,
{
	fn next_frame(&mut self) -> anyhow::Result<Option<UNMotionFrame>> {
		if let Some((submitted, native)) = self.recognition.poll()? {
			self.telemetry.atomics.recognized.fetch_add(1, Ordering::Relaxed);
			return Ok(Some(self.process_native_output_for_submitted(submitted, &native)));
		}
		let Some(mut image) = self.input.next_image_frame()? else {
			return Ok(None);
		};
		if let Some(source_fps) = self.input.observed_source_fps().filter(|fps| fps.is_finite() && *fps > 0.0) {
			let milli_fps = (source_fps * 1000.0).round().clamp(0.0, u64::MAX as f32) as u64;
			self.telemetry.atomics.observed_source_fps_milli.store(milli_fps, Ordering::Relaxed);
		}
		self.telemetry.atomics.raw_received.fetch_add(1, Ordering::Relaxed);
		if let Some(care) = &mut self.care {
			care.picture(&image, self.input.observed_source_fps().map(|fps| (fps, self.asked_fps)));
			self.telemetry.atomics.notices.store(care.notices(), Ordering::Relaxed);
		}
		if self.input_denoise_mode != InputDenoiseMode::Off {
			image = denoise_rgb8_image(
				&image,
				self.input_denoise_mode,
				self.input_denoise_temporal_iir_hz,
				&mut self.input_denoise_state,
			)?;
		}
		// Keep camera telemetry and temporal denoising at capture cadence.
		if !self.inference_pacer.admit(image.metadata.capture_timestamp_ns) {
			return Ok(None);
		}
		let debug_input_image_path = self.write_debug_input_image_if_active(&image);
		let submitted = SubmittedImageFrame::from_image(&image, debug_input_image_path);
		self.telemetry.atomics.submitted.fetch_add(1, Ordering::Relaxed);
		self.recognition.submit(image, submitted);
		Ok(None)
	}

	fn telemetry_handle(&self) -> Option<SourceTelemetryHandle> {
		Some(self.telemetry.clone())
	}
}

impl<I> CoreImageMotionFrameSource<I>
where
	I: ImageInputSource + Send + 'static,
{
	fn process_native_output_for_submitted(&mut self, submitted: SubmittedImageFrame, native: &NativeMediaPipeOutput) -> UNMotionFrame {
		self.post_processor.config.input_width = submitted.width;
		self.post_processor.config.input_height = submitted.height;
		let frame = if self.post_process_component == "none" {
			self.post_processor
				.native_raw_passthrough_frame(submitted.sequence, submitted.capture_timestamp_ns, native)
		} else {
			self.post_processor
				.process_native_output_with_sequence(submitted.sequence, submitted.capture_timestamp_ns, native)
		};
		self.telemetry.atomics.frames_emitted.fetch_add(1, Ordering::Relaxed);
		#[cfg(all(test, windows))]
		camera_probe::trace_arms(native, &frame);
		self.push_debug_analysis_sample(&submitted, native, &frame);
		self.telemetry
			.figure
			.offer(|| figure_points(native, submitted.width as f32 / submitted.height.max(1) as f32));
		self.telemetry.face.offer(|| face_scores(&native.face));
		if let Some(care) = &mut self.care {
			care.found(native, submitted.capture_timestamp_ns);
		}
		frame
	}

	fn write_debug_input_image_if_active(&self, image: &ImageFrame) -> Option<String> {
		if !cfg!(feature = "diagnostic-images") || !self.telemetry.debug.is_active() {
			return None;
		}
		let output_dir = self.telemetry.debug.output_dir()?;
		let file_name = format!(
			"{}-seq{}-ts{}.png",
			self.input_component.replace([':', '/', '\\'], "_"),
			image.metadata.sequence,
			image.metadata.capture_timestamp_ns
		);
		let path = output_dir.join(file_name);
		match write_debug_rgb_png(image, &path) {
			Ok(()) => Some(path.display().to_string()),
			Err(error) => {
				warn!(
					target: "un_motion_core::unmotion_source",
					error = %error,
					path = %path.display(),
					"failed to write analysis input image",
				);
				None
			}
		}
	}

	fn push_debug_analysis_sample(&self, submitted: &SubmittedImageFrame, native: &NativeMediaPipeOutput, frame: &UNMotionFrame) {
		if !self.telemetry.debug.is_active() {
			return;
		}
		let sample = serde_json::json!({
			"kind": "mediapipe-analysis-frame",
			"schema": "un-motion.dev.mediapipe-analysis.v1",
			"sourceId": &self.telemetry.source_id,
			"inputComponent": &self.input_component,
			"runtimeEngine": &self.runtime_engine,
			"postProcess": &self.post_process_component,
			"input": {
				"sequence": submitted.sequence,
				"captureTimestampNs": submitted.capture_timestamp_ns,
				"width": submitted.width,
				"height": submitted.height,
				"sourceLabel": submitted.source_label.as_deref(),
				"imagePath": submitted.debug_input_image_path.as_deref(),
			},
			"native": native_output_debug_json(native),
			"unmotionFrame": frame,
		});
		self.telemetry.debug.push_sample(sample);
	}
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum InputDenoiseMode {
	#[default]
	Off,
	TemporalIir,
}

impl InputDenoiseMode {
	fn from_config(value: &str) -> Self {
		match value.trim().to_ascii_lowercase().as_str() {
			"temporal-iir" | "temporal_iir" | "temporal-iir-10hz" | "temporal_iir_10hz" | "temporal-iir-8hz" | "temporal_iir_8hz"
			| "temporal-iir-6hz" | "temporal_iir_6hz" | "temporal-iir-4hz" | "temporal_iir_4hz" | "temporal-iir-2hz"
			| "temporal_iir_2hz" => Self::TemporalIir,
			_ => Self::Off,
		}
	}
}

#[derive(Default)]
struct InputDenoiseState {
	previous_temporal: Option<TemporalIirFrame>,
}

struct TemporalIirFrame {
	width: u32,
	height: u32,
	stride_bytes: u32,
	capture_timestamp_ns: u64,
	data: Arc<[u8]>,
}

fn denoise_rgb8_image(
	image: &ImageFrame,
	mode: InputDenoiseMode,
	temporal_iir_hz: f64,
	state: &mut InputDenoiseState,
) -> anyhow::Result<ImageFrame> {
	if mode == InputDenoiseMode::Off {
		return Ok(image.clone());
	}
	if image.pixel_format != PixelFormat::Rgb8 {
		anyhow::bail!("input denoise currently requires Rgb8 ImageFrame input");
	}
	if image.width < 3 || image.height < 3 {
		return Ok(image.clone());
	}
	match mode {
		InputDenoiseMode::Off => Ok(image.clone()),
		InputDenoiseMode::TemporalIir => Ok(apply_temporal_iir_denoise(image, state, temporal_iir_hz)),
	}
}

fn apply_temporal_iir_denoise(input: &ImageFrame, state: &mut InputDenoiseState, cutoff_hz: f64) -> ImageFrame {
	const DEFAULT_DT_SECONDS: f64 = 1.0 / 60.0;
	let source = &input.data;
	let compatible_previous = state.previous_temporal.as_ref().filter(|previous| {
		previous.width == input.width
			&& previous.height == input.height
			&& previous.stride_bytes == input.stride_bytes
			&& previous.data.len() == source.len()
			&& input.metadata.capture_timestamp_ns > previous.capture_timestamp_ns
	});
	if compatible_previous.is_none() {
		let data = Arc::<[u8]>::from(source.to_vec());
		state.previous_temporal = Some(TemporalIirFrame {
			width: input.width,
			height: input.height,
			stride_bytes: input.stride_bytes,
			capture_timestamp_ns: input.metadata.capture_timestamp_ns,
			data: Arc::clone(&data),
		});
		return image_frame_with_data(input, data);
	};
	let previous = state.previous_temporal.as_mut().expect("compatible previous temporal frame");
	let dt_seconds =
		((input.metadata.capture_timestamp_ns - previous.capture_timestamp_ns) as f64 / 1_000_000_000.0).clamp(1.0 / 240.0, 0.25);
	let dt_seconds = if dt_seconds.is_finite() { dt_seconds } else { DEFAULT_DT_SECONDS };
	let rc = 1.0 / (2.0 * std::f64::consts::PI * cutoff_hz.max(0.1));
	let alpha = ((dt_seconds / (rc + dt_seconds)).clamp(0.0, 1.0) * 256.0).round() as i32;
	let inverse_alpha = 256 - alpha;
	let filtered_data = Arc::make_mut(&mut previous.data);
	for (index, current) in source.iter().copied().enumerate() {
		let filtered = (filtered_data[index] as i32 * inverse_alpha + current as i32 * alpha + 128) >> 8;
		filtered_data[index] = filtered.clamp(0, 255) as u8;
	}
	previous.capture_timestamp_ns = input.metadata.capture_timestamp_ns;
	let data = Arc::clone(&previous.data);
	image_frame_with_data(input, data)
}

fn image_frame_with_data(input: &ImageFrame, data: Arc<[u8]>) -> ImageFrame {
	ImageFrame {
		metadata: input.metadata.clone(),
		width: input.width,
		height: input.height,
		stride_bytes: input.stride_bytes,
		pixel_format: input.pixel_format,
		data,
	}
}

fn open_file_image_source(config: &CoreMotionFrameStreamConfig) -> anyhow::Result<Option<CoreMotionFrameSource>> {
	let path = config
		.input_path
		.as_ref()
		.context("file-image Motion frame stream requires inputPath")?;
	let input = FileImageInputSource::open(file_image_input_config(config, PathBuf::from(path))?)
		.with_context(|| format!("failed to open file-image input {path}"))?;
	Ok(Some(CoreMotionFrameSource::FileImage(Box::new(open_image_source(
		config,
		input,
		format!("file-image:{}", config.profile_stream_id),
		"MediaPipe Native File Image",
	)?))))
}

fn open_file_video_source(config: &CoreMotionFrameStreamConfig) -> anyhow::Result<Option<CoreMotionFrameSource>> {
	let path = config
		.input_path
		.as_ref()
		.context("file-video Motion frame stream requires inputPath")?;
	let input = FileVideoInputSource::open(file_video_input_config(config, PathBuf::from(path))?)
		.with_context(|| format!("failed to open file-video input {path}"))?;
	Ok(Some(CoreMotionFrameSource::FileVideo(Box::new(open_image_source(
		config,
		input,
		format!("file-video:{}", config.profile_stream_id),
		"MediaPipe Native File Video",
	)?))))
}

/// 録った動きを流す。認識は動かさない。
fn open_replay_source(config: &CoreMotionFrameStreamConfig) -> anyhow::Result<Option<CoreMotionFrameSource>> {
	let path = config
		.input_path
		.as_ref()
		.context("file-motion Motion frame stream requires inputPath")?;
	let nanos = |seconds: f64| (seconds.clamp(0., 86_400.) * 1e9) as u64;
	let play = Play {
		start: nanos(config.input_range.0),
		end: config.input_range.1.map(nanos),
		repeat: config.input_repeat,
	};
	let source = ReplaySource::open(format!("file-motion:{}", config.profile_stream_id), Path::new(path), play)?;
	Ok(Some(CoreMotionFrameSource::Replay(Box::new(source))))
}

fn open_directshow_source(config: &CoreMotionFrameStreamConfig) -> anyhow::Result<Option<CoreMotionFrameSource>> {
	let (width, height) = capture_dimensions(config);
	info!(
		target: "un_motion_core::unmotion_source",
		device_id = %config.device_id,
		width,
		height,
		input_fps = config.input_fps,
		input_pixel_format = ?config.input_pixel_format,
		profile_stream_id = %config.profile_stream_id,
		"opening DirectShow webcam backend",
	);
	let capture_config = DirectShowCaptureConfig::new(width, height, config.input_fps).with_pixel_format(config.input_pixel_format.clone());
	let input = SharedCamera::open(&config.device_id, capture_config, config.camera_exposure)?;
	Ok(Some(CoreMotionFrameSource::DirectShow(Box::new(open_image_source(
		config,
		input,
		format!("webcam-directshow:{}", config.profile_stream_id),
		"MediaPipe Native DirectShow",
	)?))))
}

fn open_image_source<I>(
	config: &CoreMotionFrameStreamConfig,
	input: I,
	source_id: String,
	display_name: impl Into<String>,
) -> anyhow::Result<CoreImageMotionFrameSource<I>>
where
	I: ImageInputSource + Send + 'static,
{
	let parts = recognized_parts(&config.media_pipe_post_process);
	let together = config.media_pipe_num_threads != Some(1);
	info!(
		target: "un_motion_core::unmotion_source",
		profile_stream_id = %config.profile_stream_id,
		face = parts.face,
		hands = parts.hands,
		together,
		"opening picture recognition",
	);
	let (mut body, mut details) = NativeMediaPipeImageEngine::new(
		parts,
		Effort {
			together,
			reuse_still_hands: config.media_pipe_reuse_still_hands,
		},
	)
	.into_stages();
	let recognition = RecognitionWorker::spawn(
		move |image| body.read(image),
		move |image, found| details.read(image, found),
		together && (parts.face || parts.hands),
	)?;
	let post_processor = MediaPipePostProcessor::new(media_pipe_post_process_config(
		&config.media_pipe_post_process,
		source_id.clone(),
		display_name,
	));
	let telemetry_kind = source_id
		.split_once(':')
		.map(|(prefix, _)| prefix.to_string())
		.unwrap_or_else(|| config.input_component.clone());
	let telemetry = SourceTelemetryHandle::new(telemetry_kind, source_id);

	Ok(CoreImageMotionFrameSource {
		input,
		recognition,
		post_processor,
		post_process_component: config.post_process_component.clone(),
		input_component: config.input_component.clone(),
		input_denoise_mode: InputDenoiseMode::from_config(&config.input_denoise_mode),
		input_denoise_temporal_iir_hz: config.input_denoise_temporal_iir_hz,
		input_denoise_state: InputDenoiseState::default(),
		runtime_engine: config.runtime_engine.clone(),
		inference_pacer: LiveInferencePacer::new(
			config
				.media_pipe_inference_fps
				.filter(|_| config.input_component == "webcam-directshow"),
		),
		telemetry,
		care: (config.input_component == "webcam-directshow").then(CameraCare::default),
		asked_fps: config.input_fps as f32,
	})
}

#[cfg(test)]
#[path = "advanced_image_tests.rs"]
mod advanced_image_tests;

fn file_image_input_config(config: &CoreMotionFrameStreamConfig, path: PathBuf) -> anyhow::Result<FileImageInputConfig> {
	Ok(FileImageInputConfig {
		source_id: format!("file-image:{}", config.profile_stream_id),
		source_label: path.file_name().map(|name| name.to_string_lossy().to_string()),
		path,
		emission_mode: if config.input_repeat {
			FileImageEmissionMode::RepeatFps(config.input_fps)
		} else {
			FileImageEmissionMode::Once
		},
		resize: config.input_resize.as_ref().map(image_resize_options).transpose()?,
	})
}

fn file_video_input_config(config: &CoreMotionFrameStreamConfig, path: PathBuf) -> anyhow::Result<FileVideoInputConfig> {
	let (width, height) = capture_dimensions(config);
	let mut video = FileVideoInputConfig::new(path.clone(), width, height, config.input_fps);
	video.source_id = format!("file-video:{}", config.profile_stream_id);
	video.source_label = path.file_name().map(|name| name.to_string_lossy().to_string());
	video.repeat = config.input_repeat;
	if let Some(ffmpeg_path) = config.input_ffmpeg_path.as_deref().filter(|path| !path.trim().is_empty()) {
		video.ffmpeg_path = PathBuf::from(ffmpeg_path);
	}
	Ok(video)
}

fn image_resize_options(config: &CoreUnmotionResizeConfig) -> anyhow::Result<ImageResizeOptions> {
	Ok(ImageResizeOptions {
		preserve_aspect_ratio: config.preserve_aspect_ratio,
		reference_axis: match config.axis.as_str() {
			"height" => ResizeAxis::Height,
			_ => ResizeAxis::Width,
		},
		reference_length: config.reference,
		output_width: config.width,
		output_height: config.height,
		pad_color: RgbaColor::parse_rrggbbaa(&config.pad_color)?,
	})
}

fn capture_dimensions(config: &CoreMotionFrameStreamConfig) -> (u32, u32) {
	(config.input_width.unwrap_or(640), config.input_height.unwrap_or(480))
}

/// 使わない部分のモデルは動かさない。
fn recognized_parts(post_process: &CoreMediaPipePostProcessSettings) -> Parts {
	Parts {
		face: post_process.head_enabled || post_process.face_enabled,
		hands: post_process.hands_enabled || post_process.arms_ik_enabled,
	}
}

fn media_pipe_post_process_config(
	post_process: &CoreMediaPipePostProcessSettings,
	source_id: impl Into<String>,
	display_name: impl Into<String>,
) -> MediaPipePostProcessConfig {
	MediaPipePostProcessConfig {
		head_enabled: post_process.head_enabled,
		face_enabled: post_process.face_enabled,
		hands_enabled: post_process.hands_enabled,
		arms_ik_enabled: post_process.arms_ik_enabled,
		torso_enabled: post_process.torso_enabled,
		legs_enabled: post_process.legs_enabled,
		feet_enabled: post_process.feet_enabled,
		include_fingers: post_process.hands_enabled,
		min_landmark_confidence: post_process.min_landmark_confidence,
		camera_diagonal_view_angle_deg: post_process.camera_diagonal_view_angle_deg,
		eye_open_bias: post_process.eye_open_bias,
		mirror_mode: post_process.mirror_mode.clone(),
		source_id: source_id.into(),
		display_name: display_name.into(),
		face_pose_model: post_process.face_pose_model.as_ref().map(|model| FacePoseModelConfig {
			enabled: model.enabled,
			neutral_nose_drop_eye_mouth: model.neutral_nose_drop_eye_mouth,
		}),
		face_fit: post_process.face_fit.clone(),
		rules: MediaPipePostProcessRules {
			anatomical_constraints: post_process.post_process_rules.anatomical_constraints,
			hold_lost_landmarks: post_process.post_process_rules.hold_lost_landmarks,
			ease_recovery: post_process.post_process_rules.ease_recovery,
			limit_rotation_jumps: post_process.post_process_rules.limit_rotation_jumps,
			head_source_switch_blend: post_process.post_process_rules.head_source_switch_blend,
			lost_signal_behavior: post_process.post_process_rules.lost_signal_behavior.clone(),
			lost_signal_hold_seconds: post_process.post_process_rules.lost_signal_hold_seconds,
			lost_signal_head_behavior: post_process.post_process_rules.lost_signal_head_behavior.clone(),
			lost_signal_head_hold_seconds: post_process.post_process_rules.lost_signal_head_hold_seconds,
			lost_signal_hands_behavior: post_process.post_process_rules.lost_signal_hands_behavior.clone(),
			lost_signal_hands_hold_seconds: post_process.post_process_rules.lost_signal_hands_hold_seconds,
			lost_signal_arms_behavior: post_process.post_process_rules.lost_signal_arms_behavior.clone(),
			lost_signal_arms_hold_seconds: post_process.post_process_rules.lost_signal_arms_hold_seconds,
			lost_signal_recovery_seconds: post_process.post_process_rules.lost_signal_recovery_seconds,
			lean_scale: post_process.post_process_rules.lean_scale,
			signs: post_process.post_process_rules.signs,
			head_from_pose: post_process.post_process_rules.head_from_pose,
			head_reconcile: post_process.post_process_rules.head_reconcile,
			neutral_eye_fallback: post_process.post_process_rules.neutral_eye_fallback,
			hand_camera_target: post_process.post_process_rules.hand_camera_target,
			hand_orientation: post_process.post_process_rules.hand_orientation,
			finger_derived: post_process.post_process_rules.finger_derived,
			arm_from_pose: post_process.post_process_rules.arm_from_pose,
			arm_ik_from_hands: post_process.post_process_rules.arm_ik_from_hands,
			crossed_hand_heuristic: post_process.post_process_rules.crossed_hand_heuristic,
			coordinate_correction: post_process.post_process_rules.coordinate_correction,
			final_clamp: post_process.post_process_rules.final_clamp,
		},
		..MediaPipePostProcessConfig::default()
	}
}

/// 画面に描く分だけを抜き出す。顔は、頭の位置と傾きが分かる5点だけにする。
fn figure_points(native: &NativeMediaPipeOutput, aspect: f32) -> un_motion_runtime::FigurePoints {
	let at = |p: &un_motion_mediapipe_native::NativeLandmark| [p.x * aspect, p.y];
	let NativeMediaPipeOutput { pose, hands, face } = native;
	let hand = |right: bool| {
		hands
			.hands
			.iter()
			.take(hands.hand_count as usize)
			.find(|h| h.handedness_is_right == u8::from(right))
			.map(|h| h.landmarks.iter().map(at).collect())
	};
	let arm = |first: usize| {
		(pose.landmark_count > 16).then(|| {
			let joints = [0, 2, 4].map(|step| &pose.landmarks[first + step]);
			(joints.map(at), joints.map(|p| p.visibility))
		})
	};
	un_motion_runtime::FigurePoints {
		head: (face.landmark_count > 454).then(|| un_motion_runtime::HeadPoints {
			top: at(&face.landmarks[10]),
			chin: at(&face.landmarks[152]),
			sides: [at(&face.landmarks[454]), at(&face.landmarks[234])],
			nose: at(&face.landmarks[1]),
		}),
		arms: [arm(11), arm(12)],
		hands: [hand(false), hand(true)],
	}
}

fn native_output_debug_json(native: &NativeMediaPipeOutput) -> serde_json::Value {
	serde_json::json!({
		"pose": {
			"landmarkCount": native.pose.landmark_count,
			"worldLandmarkCount": native.pose.world_landmark_count,
			"confidence": native.pose.confidence,
			"landmarks": landmarks_debug_json(&native.pose.landmarks, native.pose.landmark_count),
			"worldLandmarks": landmarks_debug_json(&native.pose.world_landmarks, native.pose.world_landmark_count),
		},
		"hands": {
			"handCount": native.hands.hand_count,
			"hands": native.hands.hands.iter().take(native.hands.hand_count as usize).map(|hand| serde_json::json!({
				"landmarkCount": hand.landmark_count,
				"worldLandmarkCount": hand.world_landmark_count,
				"handednessScore": hand.handedness_score,
				"handednessIsRight": hand.handedness_is_right,
				"confidence": hand.confidence,
				"landmarks": landmarks_debug_json(&hand.landmarks, hand.landmark_count),
				"worldLandmarks": landmarks_debug_json(&hand.world_landmarks, hand.world_landmark_count),
			})).collect::<Vec<_>>(),
		},
		"face": {
			"landmarkCount": native.face.landmark_count,
			"confidence": native.face.confidence,
			"landmarks": landmarks_debug_json(&native.face.landmarks, native.face.landmark_count),
		},
	})
}

fn landmarks_debug_json(landmarks: &[un_motion_mediapipe_native::NativeLandmark], count: u32) -> Vec<[f32; 5]> {
	landmarks
		.iter()
		.take(count as usize)
		.map(|landmark| [landmark.x, landmark.y, landmark.z, landmark.visibility, landmark.presence])
		.collect()
}

fn write_debug_rgb_png(image: &ImageFrame, path: &Path) -> anyhow::Result<()> {
	if image.pixel_format != PixelFormat::Rgb8 {
		anyhow::bail!("analysis input image dump supports RGB8 only, got {:?}", image.pixel_format);
	}
	let row_bytes = image.width.saturating_mul(3) as usize;
	let stride = image.stride_bytes as usize;
	let height = image.height as usize;
	let bytes = if stride == row_bytes {
		image.data.as_ref()
	} else {
		let mut packed = Vec::with_capacity(row_bytes.saturating_mul(height));
		for y in 0..height {
			let start = y.saturating_mul(stride);
			let end = start.saturating_add(row_bytes).min(image.data.len());
			if end > start {
				packed.extend_from_slice(&image.data[start..end]);
			}
		}
		return image::save_buffer_with_format(
			path,
			&packed,
			image.width,
			image.height,
			image::ColorType::Rgb8,
			image::ImageFormat::Png,
		)
		.map_err(Into::into);
	};
	image::save_buffer_with_format(
		path,
		bytes,
		image.width,
		image.height,
		image::ColorType::Rgb8,
		image::ImageFormat::Png,
	)
	.map_err(Into::into)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn temporal_iir_10hz_uses_previous_filtered_frame() {
		let first = ImageFrame::new_rgb8(1, 1, "test", 3, 3, vec![0; 27]).expect("frame");
		let mut second = ImageFrame::new_rgb8(2, 33_333_333, "test", 3, 3, vec![100; 27]).expect("frame");
		second.metadata.capture_timestamp_ns = 33_333_333;
		let mut state = InputDenoiseState::default();

		let first_out = denoise_rgb8_image(&first, InputDenoiseMode::TemporalIir, 10.0, &mut state).expect("denoise");
		let second_out = denoise_rgb8_image(&second, InputDenoiseMode::TemporalIir, 10.0, &mut state).expect("denoise");

		assert_eq!(first_out.data[12], 0);
		assert!(second_out.data[12] > 0);
		assert!(second_out.data[12] < 100);
	}

	#[test]
	fn temporal_iir_reuses_unshared_history_buffer() {
		let first = ImageFrame::new_rgb8(1, 1, "test", 3, 3, vec![0; 27]).expect("frame");
		let mut second = ImageFrame::new_rgb8(2, 33_333_333, "test", 3, 3, vec![100; 27]).expect("frame");
		second.metadata.capture_timestamp_ns = 33_333_333;
		let mut state = InputDenoiseState::default();
		let first_out = denoise_rgb8_image(&first, InputDenoiseMode::TemporalIir, 10.0, &mut state).expect("first denoise");
		let history_ptr = first_out.data.as_ptr();
		assert!(Arc::ptr_eq(
			&first_out.data,
			&state.previous_temporal.as_ref().expect("history").data
		));
		drop(first_out);

		let second_out = denoise_rgb8_image(&second, InputDenoiseMode::TemporalIir, 10.0, &mut state).expect("second denoise");

		assert_eq!(second_out.data.as_ptr(), history_ptr);
	}

	#[test]
	fn unused_parts_are_not_recognized() {
		let mut settings = CoreMediaPipePostProcessSettings {
			head_enabled: false,
			face_enabled: false,
			hands_enabled: false,
			arms_ik_enabled: false,
			..Default::default()
		};
		assert_eq!(recognized_parts(&settings), Parts { face: false, hands: false });
		settings.head_enabled = true;
		settings.arms_ik_enabled = true;
		assert_eq!(recognized_parts(&settings), Parts { face: true, hands: true });
	}

	#[test]
	fn a_picture_file_becomes_motion() {
		let mut config = crate::runtime_host::camera_probe_config();
		config.input_component = "file-image".into();
		config.input_path = Some(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/pose/pose-T.png").into());
		config.input_repeat = true;
		let mut source = open_motion_frame_source(&config).unwrap().unwrap();
		source.telemetry_handle().unwrap().figure.read();
		let start = std::time::Instant::now();
		let frame = loop {
			if let Some(frame) = source.next_frame().unwrap() {
				break frame;
			}
			assert!(start.elapsed().as_secs() < 20, "no motion");
			std::thread::sleep(std::time::Duration::from_millis(1));
		};
		assert!(frame.body.unwrap().humanoid.unwrap().bones.len() > 4);
		assert!(frame.face.unwrap().head.is_some());
		let telemetry = source.telemetry_handle().unwrap();
		let figure = telemetry.figure.read().unwrap();
		assert!(figure.head.is_some() && figure.arms.iter().all(Option::is_some));
		let count = telemetry.atomics.snapshot();
		assert!(count.submitted >= 1 && count.recognized == 1 && count.frames_emitted == 1);
	}
}

#[cfg(all(test, windows))]
#[path = "camera_probe.rs"]
mod camera_probe;
