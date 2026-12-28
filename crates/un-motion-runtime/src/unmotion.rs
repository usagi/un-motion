use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use arc_swap::ArcSwapOption;
use un_motion_frame::{BoneSample, ExpressionSample, HandMotion, HumanoidBone, SampleState, TrackingState, UNMotionFrame};
use un_motion_output_vmc::vmc_frame_pose_for_unmotion_frame;

use crate::signal_enrich::{enrich_frame_with_signal_derived_motion, frame_needs_signal_derived_motion};
use crate::{MotionPart, PartTrackingStatus, RecordTap, StreamId, StreamSnapshot, StreamState, TransformSample, upsert_part_diagnostic};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MotionFrameStreamConfig {
	pub stream_id: StreamId,
	pub stale_after_ns: u64,
}

impl MotionFrameStreamConfig {
	pub fn new(stream_id: StreamId) -> Self {
		Self {
			stream_id,
			stale_after_ns: 500_000_000,
		}
	}

	pub fn with_stale_after_ns(mut self, stale_after_ns: u64) -> Self {
		self.stale_after_ns = stale_after_ns;
		self
	}
}

pub trait MotionFrameSource: Send + 'static {
	fn next_frame(&mut self) -> anyhow::Result<Option<UNMotionFrame>>;
	/// 任意: ロックフリーなテレメトリハンドル。`Some(...)` を返すと、Capturer の
	/// runtime loop が `runtime_snapshot` の前に `load(Relaxed)` でカウンタを読み、
	/// `OutputTelemetry.sources` に積む。`None` のままなら何も計上されない。
	fn telemetry_handle(&self) -> Option<crate::SourceTelemetryHandle> {
		None
	}
}

#[derive(Clone, Debug, PartialEq)]
pub struct MotionFrameStreamPoll {
	pub stream_id: StreamId,
	pub frames: Vec<UNMotionFrame>,
	pub state: Arc<StreamState>,
	pub snapshot: StreamSnapshot,
}

impl MotionFrameStreamPoll {
	pub fn is_idle(&self) -> bool {
		self.frames.is_empty()
	}
}

pub struct MotionFrameStreamWorker<S> {
	config: MotionFrameStreamConfig,
	source: S,
	state: Arc<StreamState>,
}

struct MotionFrameStreamSinglePoll {
	stream_id: StreamId,
	frame: Option<UNMotionFrame>,
	state: Arc<StreamState>,
}

impl<S> MotionFrameStreamWorker<S>
where
	S: MotionFrameSource,
{
	pub fn new(config: MotionFrameStreamConfig, source: S) -> Self {
		let state = Arc::new(StreamState::new(config.stream_id.clone()));
		Self { config, source, state }
	}

	pub fn stream_id(&self) -> &StreamId {
		&self.config.stream_id
	}

	pub fn state(&self) -> &StreamState {
		&self.state
	}

	pub fn poll_once(&mut self) -> anyhow::Result<MotionFrameStreamPoll> {
		let poll = self.poll_single_once()?;
		let snapshot = poll.state.snapshot_at(now_unix_ns(), self.config.stale_after_ns);
		Ok(MotionFrameStreamPoll {
			stream_id: poll.stream_id,
			frames: poll.frame.into_iter().collect(),
			state: poll.state,
			snapshot,
		})
	}

	fn poll_single_once(&mut self) -> anyhow::Result<MotionFrameStreamSinglePoll> {
		let observed_at_ns = now_unix_ns();
		let frame = self.source.next_frame()?;
		if let Some(frame) = frame.as_ref() {
			let mut next_state = next_stream_state(&self.state);
			apply_unmotion_frame_to_stream_state(&mut next_state, frame, observed_at_ns);
			self.state = Arc::new(next_state);
		}

		Ok(MotionFrameStreamSinglePoll {
			stream_id: self.config.stream_id.clone(),
			frame,
			state: Arc::clone(&self.state),
		})
	}
}

fn next_stream_state(previous: &StreamState) -> StreamState {
	StreamState {
		stream_id: previous.stream_id.clone(),
		enabled: previous.enabled,
		first_packet_at_ns: previous.first_packet_at_ns,
		last_packet_at_ns: previous.last_packet_at_ns,
		last_event_at_ns: previous.last_event_at_ns,
		packet_count: previous.packet_count,
		event_count: previous.event_count,
		decode_error_count: previous.decode_error_count,
		root: None,
		bones: Default::default(),
		blendshapes: Default::default(),
		part_diagnostics: Default::default(),
	}
}

#[derive(Debug)]
enum MotionFrameStreamWorkerControl {
	Stop,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MotionFrameStreamWorkerMessage {
	Poll(Box<MotionFrameStreamPoll>),
	Error { stream_id: StreamId, message: String },
	Stopped { stream_id: StreamId },
}

pub struct MotionFrameStreamWorkerHandle {
	pub stream_id: StreamId,
	/// `MotionFrameSource::telemetry_handle()` で取得した
	/// ロックフリーカウンタへの参照。Capturer の runtime loop が
	/// `runtime_snapshot` 直前に `Arc<SourceStageAtomics>::load(Relaxed)` で読む。
	pub telemetry: Option<crate::SourceTelemetryHandle>,
	control_tx: Sender<MotionFrameStreamWorkerControl>,
	join: Option<JoinHandle<()>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LatestMotionFrame {
	pub stream_id: StreamId,
	pub frame: Arc<UNMotionFrame>,
	pub state: Arc<StreamState>,
}

#[derive(Clone)]
pub struct LatestMotionFrameSlot {
	inner: Arc<ArcSwapOption<LatestMotionFrame>>,
}

impl LatestMotionFrameSlot {
	pub fn new() -> Self {
		Self {
			inner: Arc::new(ArcSwapOption::from(None)),
		}
	}

	pub fn store(&self, latest: LatestMotionFrame) {
		self.inner.store(Some(Arc::new(latest)));
	}

	pub fn load(&self) -> Option<Arc<LatestMotionFrame>> {
		self.inner.load_full()
	}
}

impl Default for LatestMotionFrameSlot {
	fn default() -> Self {
		Self::new()
	}
}

pub struct LatestMotionFrameStreamWorkerHandle {
	pub stream_id: StreamId,
	pub telemetry: Option<crate::SourceTelemetryHandle>,
	pub slot: LatestMotionFrameSlot,
	control_tx: Sender<MotionFrameStreamWorkerControl>,
	join: Option<JoinHandle<()>>,
}

impl LatestMotionFrameStreamWorkerHandle {
	pub fn stop(&self) {
		let _ = self.control_tx.send(MotionFrameStreamWorkerControl::Stop);
	}

	pub fn join(mut self) -> thread::Result<()> {
		self.stop();
		if let Some(join) = self.join.take() { join.join() } else { Ok(()) }
	}
}

impl Drop for LatestMotionFrameStreamWorkerHandle {
	fn drop(&mut self) {
		let _ = self.control_tx.send(MotionFrameStreamWorkerControl::Stop);
	}
}

impl MotionFrameStreamWorkerHandle {
	pub fn stop(&self) {
		let _ = self.control_tx.send(MotionFrameStreamWorkerControl::Stop);
	}

	pub fn join(mut self) -> thread::Result<()> {
		self.stop();
		if let Some(join) = self.join.take() { join.join() } else { Ok(()) }
	}
}

impl Drop for MotionFrameStreamWorkerHandle {
	fn drop(&mut self) {
		let _ = self.control_tx.send(MotionFrameStreamWorkerControl::Stop);
	}
}

pub fn spawn_motion_frame_stream_worker<S>(
	config: MotionFrameStreamConfig,
	source: S,
	output_tx: Sender<MotionFrameStreamWorkerMessage>,
	idle_sleep: Duration,
) -> anyhow::Result<MotionFrameStreamWorkerHandle>
where
	S: MotionFrameSource,
{
	let telemetry = source.telemetry_handle();
	let mut worker = MotionFrameStreamWorker::new(config, source);
	let stream_id = worker.stream_id().clone();
	let (control_tx, control_rx) = mpsc::channel();
	let thread_stream_id = stream_id.clone();
	let join = thread::spawn(move || run_frame_stream_worker(&mut worker, control_rx, output_tx, idle_sleep));
	Ok(MotionFrameStreamWorkerHandle {
		stream_id: thread_stream_id,
		telemetry,
		control_tx,
		join: Some(join),
	})
}

/// CPAL owns a thread-local stream. Publish into the same latest-frame slot
/// as camera/UDP sources without creating a camera or waiting on another input.
pub fn spawn_microphone_stream_worker(
	stream_id: StreamId,
	config: crate::MicrophoneConfig,
) -> anyhow::Result<LatestMotionFrameStreamWorkerHandle> {
	anyhow::ensure!(config.enabled, "microphone source disabled");
	let slot = LatestMotionFrameSlot::new();
	let output = slot.clone();
	let id = stream_id.clone();
	let (control_tx, control_rx) = mpsc::channel();
	let (ready, started) = mpsc::sync_channel(1);
	let join = thread::Builder::new().name("unm-microphone".into()).spawn(move || {
		let mut mic = un_motion_microphone::Microphone::default();
		mic.configure(Ok(config.clone()));
		mic.read(true);
		if let Some(err) = mic.error() {
			let _ = ready.send(Err(err.to_owned()));
			return;
		}
		if ready.send(Ok(())).is_err() {
			return;
		}
		let period = Duration::from_millis(20);
		let mut next = std::time::Instant::now();
		let mut state = Arc::new(StreamState::new(id.clone()));
		let mut seq = 0;
		let mut retry = None;
		loop {
			let now = std::time::Instant::now();
			if retry.is_some_and(|at| now >= at) {
				mic.configure(Ok(config.clone()));
				retry = None;
			}
			if let Some(mouth) = mic.read(true) {
				let stamp = now_unix_ns();
				let mut frame = UNMotionFrame::new(seq);
				frame.header.frame_timestamp_ns = stamp;
				frame.header.expected_dt_ns = Some(period.as_nanos() as u64);
				frame.mouth = Some(crate::zenoh_output::voice_mouth(mouth));
				let mut updated = next_stream_state(&state);
				apply_unmotion_frame_to_stream_state(&mut updated, &frame, stamp);
				state = Arc::new(updated);
				output.store(LatestMotionFrame {
					stream_id: id.clone(),
					frame: Arc::new(frame),
					state: state.clone(),
				});
				seq += 1;
			} else if retry.is_none()
				&& let Some(message) = mic.error()
			{
				tracing::warn!(%message,"microphone lost, retrying in two seconds");
				retry = Some(now + Duration::from_secs(2));
			}
			next += period;
			let end = std::time::Instant::now();
			if next < end {
				next = end + period;
			}
			if !matches!(control_rx.recv_timeout(next - end), Err(mpsc::RecvTimeoutError::Timeout)) {
				break;
			}
		}
	})?;
	started
		.recv_timeout(Duration::from_secs(10))?
		.map_err(|msg| anyhow::anyhow!("microphone: {msg}"))?;
	Ok(LatestMotionFrameStreamWorkerHandle {
		stream_id,
		telemetry: None,
		slot,
		control_tx,
		join: Some(join),
	})
}

pub fn spawn_latest_motion_frame_stream_worker<S>(
	config: MotionFrameStreamConfig,
	source: S,
	idle_sleep: Duration,
) -> anyhow::Result<LatestMotionFrameStreamWorkerHandle>
where
	S: MotionFrameSource,
{
	let telemetry = source.telemetry_handle();
	let record = telemetry.as_ref().map(|t| t.record.clone());
	let mut worker = MotionFrameStreamWorker::new(config, source);
	let stream_id = worker.stream_id().clone();
	let slot = LatestMotionFrameSlot::new();
	let thread_slot = slot.clone();
	let (control_tx, control_rx) = mpsc::channel();
	let thread_stream_id = stream_id.clone();
	let join = thread::spawn(move || run_latest_frame_stream_worker(&mut worker, control_rx, thread_slot, record, idle_sleep));
	Ok(LatestMotionFrameStreamWorkerHandle {
		stream_id: thread_stream_id,
		telemetry,
		slot,
		control_tx,
		join: Some(join),
	})
}

fn run_frame_stream_worker<S>(
	worker: &mut MotionFrameStreamWorker<S>,
	control_rx: Receiver<MotionFrameStreamWorkerControl>,
	output_tx: Sender<MotionFrameStreamWorkerMessage>,
	idle_sleep: Duration,
) where
	S: MotionFrameSource,
{
	loop {
		if matches!(control_rx.try_recv(), Ok(MotionFrameStreamWorkerControl::Stop)) {
			break;
		}

		match worker.poll_once() {
			Ok(poll) => {
				let idle = poll.is_idle();
				if !idle && output_tx.send(MotionFrameStreamWorkerMessage::Poll(Box::new(poll))).is_err() {
					break;
				}
				if idle {
					thread::sleep(idle_sleep);
				}
			}
			Err(error) => {
				if output_tx
					.send(MotionFrameStreamWorkerMessage::Error {
						stream_id: worker.stream_id().clone(),
						message: error.to_string(),
					})
					.is_err()
				{
					break;
				}
				thread::sleep(idle_sleep);
			}
		}
	}

	let _ = output_tx.send(MotionFrameStreamWorkerMessage::Stopped {
		stream_id: worker.stream_id().clone(),
	});
}

fn run_latest_frame_stream_worker<S>(
	worker: &mut MotionFrameStreamWorker<S>,
	control_rx: Receiver<MotionFrameStreamWorkerControl>,
	slot: LatestMotionFrameSlot,
	record: Option<Arc<RecordTap>>,
	idle_sleep: Duration,
) where
	S: MotionFrameSource,
{
	loop {
		if matches!(control_rx.try_recv(), Ok(MotionFrameStreamWorkerControl::Stop)) {
			break;
		}

		match worker.poll_single_once() {
			Ok(poll) => {
				let idle = poll.frame.is_none();
				if let Some(frame) = poll.frame {
					let frame = Arc::new(frame);
					if let Some(record) = &record {
						record.offer(&frame);
					}
					slot.store(LatestMotionFrame {
						stream_id: poll.stream_id,
						frame,
						state: poll.state,
					});
				}
				if idle {
					thread::sleep(idle_sleep);
				}
			}
			Err(_) => {
				thread::sleep(idle_sleep);
			}
		}
	}
	if let Some(Err(error)) = record.map(|record| record.end()) {
		tracing::warn!(target: "un_motion_runtime::unmotion", %error, "the recording was not finished");
	}
}

pub fn stream_state_from_unmotion_frame(stream_id: StreamId, frame: &UNMotionFrame, observed_at_ns: u64) -> StreamState {
	let mut state = StreamState::new(stream_id);
	apply_unmotion_frame_to_stream_state(&mut state, frame, observed_at_ns);
	state
}

pub fn apply_unmotion_frame_to_stream_state(state: &mut StreamState, frame: &UNMotionFrame, observed_at_ns: u64) {
	state.packet_count = state.packet_count.saturating_add(1);
	state.first_packet_at_ns.get_or_insert(observed_at_ns);
	state.last_packet_at_ns = Some(observed_at_ns);

	let canonical_frame;
	let pose_frame = if frame_needs_signal_derived_motion(frame) {
		canonical_frame = {
			let mut frame = frame.clone();
			enrich_frame_with_signal_derived_motion(&mut frame);
			frame
		};
		&canonical_frame
	} else {
		frame
	};
	let pose = vmc_frame_pose_for_unmotion_frame(pose_frame);
	let mut event_count = 0_u64;
	state.root = None;
	state.bones.clear();
	state.blendshapes.clear();
	state.part_diagnostics.clear();
	observe_unmotion_part_diagnostics(&mut state.part_diagnostics, pose_frame);
	if let Some(root) = pose.root {
		state.root = Some(TransformSample::new(root.name, root.position, root.rotation));
		event_count += 1;
	}
	for bone in pose.bones {
		let sample = TransformSample::new(bone.name, bone.position, bone.rotation);
		state.bones.insert(sample.name.clone(), sample);
		event_count += 1;
	}
	for (name, value) in pose.blendshapes {
		state.blendshapes.insert(name, value);
		event_count += 1;
	}
	if event_count > 0 {
		state.last_event_at_ns = Some(observed_at_ns);
		state.event_count = state.event_count.saturating_add(event_count);
	}
}

fn observe_unmotion_part_diagnostics(
	diagnostics: &mut std::collections::BTreeMap<MotionPart, crate::PartDiagnostic>,
	frame: &UNMotionFrame,
) {
	if let Some(body) = frame.body.as_ref()
		&& let Some(humanoid) = body.humanoid.as_ref()
	{
		for bone in &humanoid.bones {
			upsert_part_diagnostic(
				diagnostics,
				part_for_humanoid_bone(bone.bone),
				status_for_bone(bone),
				bone.confidence,
			);
		}
		if let Some(root) = humanoid.root.as_ref() {
			upsert_part_diagnostic(
				diagnostics,
				MotionPart::Torso,
				status_for_tracking_state(body.tracking_state),
				body.confidence.max(transform_confidence_hint(root)),
			);
		}
	}
	if let Some(face) = frame.face.as_ref() {
		if face.head.is_some() {
			upsert_part_diagnostic(
				diagnostics,
				MotionPart::Head,
				status_for_tracking_state(face.tracking_state),
				face.confidence,
			);
		}
		if !face.expressions.is_empty() {
			for expression in &face.expressions {
				observe_expression_diagnostic(diagnostics, expression, face.tracking_state);
			}
		}
	}
	observe_hand_diagnostic(diagnostics, MotionPart::LeftHand, frame.left_hand.as_ref());
	observe_hand_diagnostic(diagnostics, MotionPart::RightHand, frame.right_hand.as_ref());
}

fn observe_expression_diagnostic(
	diagnostics: &mut std::collections::BTreeMap<MotionPart, crate::PartDiagnostic>,
	expression: &ExpressionSample,
	fallback_state: TrackingState,
) {
	let status = status_for_sample_state(expression.state).unwrap_or_else(|| status_for_tracking_state(fallback_state));
	let part = if expression.name.to_ascii_lowercase().contains("eye") {
		MotionPart::Eyes
	} else {
		MotionPart::Face
	};
	upsert_part_diagnostic(diagnostics, part, status, expression.confidence);
}

fn observe_hand_diagnostic(
	diagnostics: &mut std::collections::BTreeMap<MotionPart, crate::PartDiagnostic>,
	part: MotionPart,
	hand: Option<&HandMotion>,
) {
	let Some(hand) = hand else {
		return;
	};
	upsert_part_diagnostic(diagnostics, part, status_for_tracking_state(hand.tracking_state), hand.confidence);
}

fn part_for_humanoid_bone(bone: HumanoidBone) -> MotionPart {
	match bone {
		HumanoidBone::Head
		| HumanoidBone::Neck
		| HumanoidBone::Jaw
		| HumanoidBone::LeftEye
		| HumanoidBone::RightEye
		| HumanoidBone::Unknown => MotionPart::Head,
		HumanoidBone::LeftShoulder | HumanoidBone::LeftUpperArm | HumanoidBone::LeftLowerArm => MotionPart::LeftArm,
		HumanoidBone::RightShoulder | HumanoidBone::RightUpperArm | HumanoidBone::RightLowerArm => MotionPart::RightArm,
		HumanoidBone::LeftHand => MotionPart::LeftHand,
		HumanoidBone::RightHand => MotionPart::RightHand,
		HumanoidBone::Hips | HumanoidBone::Spine | HumanoidBone::Chest | HumanoidBone::UpperChest => MotionPart::Torso,
		HumanoidBone::LeftUpperLeg | HumanoidBone::LeftLowerLeg => MotionPart::LeftLeg,
		HumanoidBone::RightUpperLeg | HumanoidBone::RightLowerLeg => MotionPart::RightLeg,
		HumanoidBone::LeftFoot | HumanoidBone::LeftToes => MotionPart::LeftFoot,
		HumanoidBone::RightFoot | HumanoidBone::RightToes => MotionPart::RightFoot,
	}
}

fn status_for_bone(bone: &BoneSample) -> PartTrackingStatus {
	status_for_sample_state(bone.state).unwrap_or(PartTrackingStatus::Estimated)
}

fn status_for_sample_state(state: SampleState) -> Option<PartTrackingStatus> {
	match state {
		SampleState::Valid => Some(PartTrackingStatus::Estimated),
		SampleState::Held | SampleState::Fallback => Some(PartTrackingStatus::Held),
		_ => None,
	}
}

fn status_for_tracking_state(state: TrackingState) -> PartTrackingStatus {
	match state {
		TrackingState::Valid => PartTrackingStatus::Estimated,
		TrackingState::Recovering => PartTrackingStatus::Recovering,
		TrackingState::Lost => PartTrackingStatus::Lost,
		_ => PartTrackingStatus::Estimated,
	}
}

fn transform_confidence_hint(_transform: &un_motion_frame::TransformSample) -> f32 {
	0.0
}

fn now_unix_ns() -> u64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|duration| duration.as_nanos() as u64)
		.unwrap_or(0)
}

#[cfg(test)]
mod tests {
	use super::*;
	use un_motion_frame::{
		BodyMotion, BoneSample, ExpressionSample, FaceMotion, HumanoidBone, HumanoidPose, Quatf, SampleState, TrackingState,
		TransformSample as FrameTransformSample, Vec3f,
	};

	struct VecFrameSource {
		frames: std::collections::VecDeque<UNMotionFrame>,
	}

	impl VecFrameSource {
		fn new(frames: Vec<UNMotionFrame>) -> Self {
			Self { frames: frames.into() }
		}
	}

	impl MotionFrameSource for VecFrameSource {
		fn next_frame(&mut self) -> anyhow::Result<Option<UNMotionFrame>> {
			Ok(self.frames.pop_front())
		}
	}

	fn frame_transform(position: [f32; 3], rotation: [f32; 4]) -> FrameTransformSample {
		FrameTransformSample {
			translation: Some(Vec3f {
				x: position[0],
				y: position[1],
				z: position[2],
			}),
			rotation: Some(Quatf {
				x: rotation[0],
				y: rotation[1],
				z: rotation[2],
				w: rotation[3],
			}),
			scale: None,
			linear_velocity: None,
			angular_velocity: None,
		}
	}

	fn face_with_expression(name: &str, value: f32) -> FaceMotion {
		FaceMotion {
			tracking_state: TrackingState::Valid,
			confidence: 1.0,
			head: None,
			expressions: vec![ExpressionSample {
				name: name.to_string(),
				value,
				confidence: 1.0,
				source_index: Some(0),
				state: SampleState::Valid,
			}],
		}
	}

	#[test]
	fn converts_direct_unmotion_frame_to_stream_state() {
		let mut frame = UNMotionFrame::new(1);
		frame.body = Some(BodyMotion {
			tracking_state: TrackingState::Valid,
			confidence: 1.0,
			humanoid: Some(HumanoidPose {
				root: Some(frame_transform([0.25, 1.0, -0.5], [0.1, 0.2, 0.3, 0.9])),
				bones: vec![
					BoneSample {
						bone: HumanoidBone::Head,
						transform: frame_transform([0.0, 0.1, 0.0], [0.0, 0.25, 0.0, 0.9682458]),
						confidence: 1.0,
						source_index: Some(0),
						state: SampleState::Valid,
					},
					BoneSample {
						bone: HumanoidBone::LeftHand,
						transform: frame_transform([-0.4, 0.7, 0.0], [0.0, 0.0, 0.0, 1.0]),
						confidence: 0.8,
						source_index: Some(0),
						state: SampleState::Valid,
					},
					BoneSample {
						bone: HumanoidBone::RightHand,
						transform: frame_transform([0.4, 0.7, 0.0], [0.0, 0.0, 0.0, 1.0]),
						confidence: 0.3,
						source_index: Some(0),
						state: SampleState::Held,
					},
				],
			}),
		});
		frame.face = Some(FaceMotion {
			tracking_state: TrackingState::Valid,
			confidence: 1.0,
			head: None,
			expressions: vec![ExpressionSample {
				name: "Joy".to_string(),
				value: 0.75,
				confidence: 1.0,
				source_index: Some(0),
				state: SampleState::Valid,
			}],
		});

		let state = stream_state_from_unmotion_frame(StreamId::new("unmotion:stream-1"), &frame, 100);

		assert_eq!(state.packet_count, 1);
		assert_eq!(state.last_event_at_ns, Some(100));
		assert_eq!(state.root.as_ref().expect("root").position, [0.25, 1.0, -0.5]);
		for (actual, expected) in state.bones["Head"].rotation.into_iter().zip([0.0, 0.25, 0.0, 0.9682458]) {
			assert!((actual - expected).abs() < 1e-6, "actual={actual} expected={expected}");
		}
		assert_eq!(state.blendshapes["Joy"], 0.75);
		assert_eq!(state.part_diagnostics[&MotionPart::Head].status, PartTrackingStatus::Estimated);
		assert_eq!(state.part_diagnostics[&MotionPart::Face].status, PartTrackingStatus::Estimated);
		assert_eq!(state.part_diagnostics[&MotionPart::LeftHand].status, PartTrackingStatus::Estimated);
		assert_eq!(state.part_diagnostics[&MotionPart::LeftHand].confidence, 0.8);
		assert_eq!(state.part_diagnostics[&MotionPart::RightHand].status, PartTrackingStatus::Held);
		assert_eq!(state.part_diagnostics[&MotionPart::RightHand].confidence, 0.3);
	}

	#[test]
	fn converts_face_motion_unmotion_frame_to_stream_state() {
		let mut frame = UNMotionFrame::new(2);
		frame.face = Some(FaceMotion {
			tracking_state: TrackingState::Valid,
			confidence: 1.0,
			head: None,
			expressions: vec![ExpressionSample {
				name: "eyeBlinkLeft".to_string(),
				value: 0.75,
				confidence: 1.0,
				source_index: Some(0),
				state: SampleState::Valid,
			}],
		});

		let state = stream_state_from_unmotion_frame(StreamId::new("unmotion:stream-2"), &frame, 200);

		assert_eq!(state.blendshapes["eyeBlinkLeft"], 0.75);
		assert_eq!(state.last_event_at_ns, Some(200));
	}

	#[test]
	fn applying_unmotion_frames_preserves_counters_and_replaces_latest_values() {
		let mut state = StreamState::new(StreamId::new("unmotion:stream-3"));
		let mut first = UNMotionFrame::new(3);
		first.face = Some(face_with_expression("jawOpen", 0.2));
		let mut second = UNMotionFrame::new(4);
		second.face = Some(face_with_expression("jawOpen", 0.8));

		apply_unmotion_frame_to_stream_state(&mut state, &first, 300);
		apply_unmotion_frame_to_stream_state(&mut state, &second, 400);

		assert_eq!(state.packet_count, 2);
		assert_eq!(state.first_packet_at_ns, Some(300));
		assert_eq!(state.last_packet_at_ns, Some(400));
		assert_eq!(state.blendshapes["jawOpen"], 0.8);
	}

	#[test]
	fn applying_unmotion_frame_clears_bones_that_disappear_from_snapshot() {
		let mut state = StreamState::new(StreamId::new("unmotion:stream-5"));
		let mut first = UNMotionFrame::new(5);
		first.body = Some(BodyMotion {
			tracking_state: TrackingState::Valid,
			confidence: 1.0,
			humanoid: Some(HumanoidPose {
				root: None,
				bones: vec![BoneSample {
					bone: HumanoidBone::LeftUpperArm,
					transform: frame_transform([0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]),
					confidence: 1.0,
					source_index: Some(0),
					state: SampleState::Valid,
				}],
			}),
		});
		let second = UNMotionFrame::new(6);

		apply_unmotion_frame_to_stream_state(&mut state, &first, 500);
		assert!(state.bones.contains_key("LeftUpperArm"));

		apply_unmotion_frame_to_stream_state(&mut state, &second, 600);

		assert!(!state.bones.contains_key("LeftUpperArm"));
		assert_eq!(state.packet_count, 2);
		assert_eq!(state.last_packet_at_ns, Some(600));
	}

	#[test]
	fn worker_polls_frame_source_into_stream_state() {
		let mut frame = UNMotionFrame::new(5);
		frame.face = Some(face_with_expression("jawOpen", 0.5));
		let mut worker = MotionFrameStreamWorker::new(
			MotionFrameStreamConfig::new(StreamId::new("unmotion:stream-4")).with_stale_after_ns(1_000_000),
			VecFrameSource::new(vec![frame]),
		);

		let poll = worker.poll_once().expect("poll");

		assert_eq!(poll.frames.len(), 1);
		assert_eq!(poll.stream_id, StreamId::new("unmotion:stream-4"));
		assert_eq!(poll.state.packet_count, 1);
		assert_eq!(poll.state.blendshapes["jawOpen"], 0.5);
		assert_eq!(poll.snapshot.stream_id, StreamId::new("unmotion:stream-4"));
		assert!(Arc::ptr_eq(&poll.state, &worker.state));
	}

	#[test]
	fn spawned_worker_emits_poll_messages_until_stopped() {
		let mut frame = UNMotionFrame::new(6);
		frame.face = Some(face_with_expression("eyeBlinkLeft", 0.6));
		let (tx, rx) = mpsc::channel();
		let handle = spawn_motion_frame_stream_worker(
			MotionFrameStreamConfig::new(StreamId::new("unmotion:stream-5")),
			VecFrameSource::new(vec![frame]),
			tx,
			Duration::from_millis(1),
		)
		.expect("spawn worker");

		let poll = rx.recv_timeout(Duration::from_secs(1)).expect("poll");
		handle.join().expect("join");
		let stopped = rx.recv_timeout(Duration::from_secs(1)).expect("stopped");

		let MotionFrameStreamWorkerMessage::Poll(poll) = poll else {
			panic!("expected poll message");
		};
		assert_eq!(poll.stream_id, StreamId::new("unmotion:stream-5"));
		assert_eq!(poll.state.blendshapes["eyeBlinkLeft"], 0.6);
		assert!(matches!(
			stopped,
			MotionFrameStreamWorkerMessage::Stopped { stream_id } if stream_id == StreamId::new("unmotion:stream-5")
		));
	}

	#[test]
	fn spawned_latest_worker_publishes_latest_slot_without_queueing() {
		let mut first = UNMotionFrame::new(7);
		first.face = Some(face_with_expression("jawOpen", 0.2));
		let mut second = UNMotionFrame::new(8);
		second.face = Some(face_with_expression("jawOpen", 0.8));
		let handle = spawn_latest_motion_frame_stream_worker(
			MotionFrameStreamConfig::new(StreamId::new("unmotion:stream-latest")),
			VecFrameSource::new(vec![first, second]),
			Duration::from_millis(1),
		)
		.expect("spawn latest worker");

		let deadline = std::time::Instant::now() + Duration::from_secs(1);
		let mut latest = None;
		while std::time::Instant::now() < deadline {
			latest = handle.slot.load();
			if latest.as_ref().is_some_and(|frame| frame.frame.header.sequence == 8) {
				break;
			}
			thread::sleep(Duration::from_millis(5));
		}
		handle.join().expect("join");

		let latest = latest.expect("latest frame");
		assert_eq!(latest.stream_id, StreamId::new("unmotion:stream-latest"));
		assert_eq!(latest.frame.header.sequence, 8);
		assert_eq!(latest.state.packet_count, 2);
		assert_eq!(latest.state.blendshapes["jawOpen"], 0.8);
	}
}
