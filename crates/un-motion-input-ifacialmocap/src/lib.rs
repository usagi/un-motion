use std::collections::HashMap;
use std::io::{ErrorKind, Read};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use un_motion_frame::{
	Absence, BodyMotion, BoneSample, CoordinateSpace, EyeMotion, FaceMotion, GazeSample, Handedness, HumanoidBone, HumanoidPose,
	LengthUnit, MotionHeader, MotionSignal, MotionSignalValue, MotionSourceInfo, MotionSourceKind, Quatf, SampleState, TimestampBasis,
	TrackingState, TransformSample, UNMotionFrame, Vec3f,
};

pub const IFACIALMOCAP_UDP_PORT: u16 = 49983;
pub const IFACIALMOCAP_TCP_PORT: u16 = 49986;
const TCP_REASSEMBLY_MAX_BYTES: usize = 64 * 1024;
const MAX_RECEIVES_PER_POLL: usize = 64;
const TCP_RECONNECT_DELAY: Duration = Duration::from_secs(1);
const TCP_FRAME_DELIMITER: &str = "___iFacialMocap";
const IFACIALMOCAP_EYE_ROTATION_SCALE: f32 = 0.35;
const IFACIALMOCAP_EYE_ROTATION_CLAMP_DEG: f32 = 8.0;
const IFACIALMOCAP_EYE_ROTATION_DEADZONE_DEG: f32 = 1.25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IfacialMocapTransport {
	Udp,
	Tcp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IfacialMocapInputConfig {
	pub source_id: String,
	pub bind_addr: SocketAddr,
	pub remote_addr: Option<SocketAddr>,
	pub transport: IfacialMocapTransport,
	pub start_command: Option<String>,
}

impl IfacialMocapInputConfig {
	pub fn udp(bind_addr: SocketAddr) -> Self {
		Self {
			source_id: "ifacialmocap:udp".to_string(),
			bind_addr,
			remote_addr: None,
			transport: IfacialMocapTransport::Udp,
			start_command: Some("iFacialMocap_sahne".to_string()),
		}
	}

	pub fn tcp(remote_addr: SocketAddr) -> Self {
		Self {
			source_id: "ifacialmocap:tcp".to_string(),
			bind_addr: "0.0.0.0:0".parse().expect("valid wildcard addr"),
			remote_addr: Some(remote_addr),
			transport: IfacialMocapTransport::Tcp,
			start_command: None,
		}
	}
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EulerDeg {
	pub yaw: f32,
	pub pitch: f32,
	pub roll: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct IfacialMocapFrame {
	pub source_id: String,
	pub received_timestamp_ns: u64,
	pub head: EulerDeg,
	pub left_eye: EulerDeg,
	pub right_eye: EulerDeg,
	pub confidence: f32,
	pub expressions: Vec<(String, f32)>,
}

impl IfacialMocapFrame {
	pub fn to_unmotion_frame(&self, sequence: u64) -> UNMotionFrame {
		let mut frame = UNMotionFrame::new(sequence);
		let expression_lookup = ExpressionLookup::new(&self.expressions);
		let output_expressions = output_expression_samples(&expression_lookup);
		let blink_left = expression_output_value(&output_expressions, "EyeBlinkLeft");
		let blink_right = expression_output_value(&output_expressions, "EyeBlinkRight");
		let head = mirror_euler_left_right(self.head);
		// `eyes` は目の本当の向き。目の骨には、白目にならない角度まで縮めた物を入れる。
		let (left_gaze, right_gaze) = (mirror_euler_left_right(self.left_eye), mirror_euler_left_right(self.right_eye));
		let (left_eye, right_eye) = (conditioned_eye_euler(left_gaze), conditioned_eye_euler(right_gaze));
		frame.header = MotionHeader {
			magic: MotionHeader::MAGIC,
			version_major: MotionHeader::VERSION_MAJOR,
			version_minor: MotionHeader::VERSION_MINOR,
			sequence,
			timestamp_basis: TimestampBasis::UnixEpoch,
			capture_timestamp_ns: self.received_timestamp_ns,
			frame_timestamp_ns: self.received_timestamp_ns,
			processed_timestamp_ns: now_unix_ns(),
			coordinate_space: CoordinateSpace::UNMotion,
			handedness: Handedness::LeftHanded,
			length_unit: LengthUnit::Normalized,
			stream_id: Some(self.source_id.clone()),
			expected_dt_ns: None,
		};
		frame.sources.push(MotionSourceInfo {
			source_id: self.source_id.clone(),
			source_kind: MotionSourceKind::FaceId,
			display_name: Some("iFacialMocap".to_string()),
			confidence: self.confidence,
			latency_ns: None,
			state: tracking_state(self.confidence),
		});

		let source_index = Some(0);
		let seen = tracking_state(self.confidence) != TrackingState::Lost;
		if !seen {
			frame.parts.eyes.absence = Some(Absence::Unknown);
			frame.parts.face.absence = Some(Absence::Unknown);
		}
		frame.eyes = seen.then(|| EyeMotion {
			tracking_state: tracking_state(self.confidence),
			confidence: self.confidence,
			left_gaze: Some(gaze_from_euler(left_gaze, self.confidence)),
			right_gaze: Some(gaze_from_euler(right_gaze, self.confidence)),
			combined_gaze: Some(gaze_from_euler(average_euler(left_gaze, right_gaze), self.confidence)),
			blink_left,
			blink_right,
		});

		frame.body = Some(BodyMotion {
			tracking_state: tracking_state(self.confidence),
			confidence: self.confidence,
			humanoid: Some(HumanoidPose {
				root: None,
				bones: vec![
					bone_sample(HumanoidBone::Head, head, self.confidence, source_index),
					bone_sample(HumanoidBone::LeftEye, left_eye, self.confidence, source_index),
					bone_sample(HumanoidBone::RightEye, right_eye, self.confidence, source_index),
				],
			}),
		});

		push_scalar_signal(&mut frame, "head.yaw", head.yaw, self.confidence, source_index);
		push_scalar_signal(&mut frame, "head.pitch", head.pitch, self.confidence, source_index);
		push_scalar_signal(&mut frame, "head.roll", head.roll, self.confidence, source_index);
		push_scalar_signal(&mut frame, "eye.left.yaw", left_eye.yaw, self.confidence, source_index);
		push_scalar_signal(&mut frame, "eye.left.pitch", left_eye.pitch, self.confidence, source_index);
		push_scalar_signal(&mut frame, "eye.right.yaw", right_eye.yaw, self.confidence, source_index);
		push_scalar_signal(&mut frame, "eye.right.pitch", right_eye.pitch, self.confidence, source_index);
		for (output_name, value) in &output_expressions {
			push_scalar_signal(
				&mut frame,
				format!("face.{output_name}"),
				value.clamp(0.0, 1.0),
				self.confidence,
				source_index,
			);
		}
		frame.face = Some(FaceMotion {
			tracking_state: tracking_state(self.confidence),
			confidence: self.confidence,
			head: Some(transform_from_euler(head)),
			expressions: output_expressions
				.into_iter()
				.map(|(name, value)| un_motion_frame::ExpressionSample {
					name,
					value: value.clamp(0.0, 1.0),
					confidence: self.confidence,
					source_index,
					state: SampleState::Valid,
				})
				.collect(),
		});
		frame.metadata.producer = Some("un-motion-input-ifacialmocap".to_string());
		frame.metadata.notes.push("source_protocol=ifacialmocap".to_string());
		frame
	}
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct IfacialMocapPollBatch {
	pub frames: Vec<IfacialMocapFrame>,
	pub decode_errors: u64,
	pub decode_error_examples: Vec<String>,
}

pub struct IfacialMocapInputSource {
	config: IfacialMocapInputConfig,
	udp_socket: Option<UdpSocket>,
	tcp_stream: Option<TcpStream>,
	tcp_reconnect_after: Option<Instant>,
	tcp_reassembly_buffer: Vec<u8>,
	receive_buffer: [u8; 8192],
	tcp_read_buffer: [u8; 4096],
}

impl IfacialMocapInputSource {
	pub fn bind(config: IfacialMocapInputConfig) -> anyhow::Result<Self> {
		let mut source = Self {
			config,
			udp_socket: None,
			tcp_stream: None,
			tcp_reconnect_after: None,
			tcp_reassembly_buffer: Vec::with_capacity(4096),
			receive_buffer: [0; 8192],
			tcp_read_buffer: [0; 4096],
		};
		match source.config.transport {
			IfacialMocapTransport::Udp => source.bind_udp()?,
			IfacialMocapTransport::Tcp => source.connect_tcp()?,
		}
		Ok(source)
	}

	pub fn local_addr(&self) -> anyhow::Result<SocketAddr> {
		match self.config.transport {
			IfacialMocapTransport::Udp => Ok(self
				.udp_socket
				.as_ref()
				.ok_or_else(|| anyhow::anyhow!("UDP socket is not bound"))?
				.local_addr()?),
			IfacialMocapTransport::Tcp => Ok(self
				.tcp_stream
				.as_ref()
				.ok_or_else(|| anyhow::anyhow!("TCP stream is not connected"))?
				.local_addr()?),
		}
	}

	pub fn source_id(&self) -> &str {
		&self.config.source_id
	}

	pub fn poll_frames(&mut self) -> anyhow::Result<Vec<IfacialMocapFrame>> {
		Ok(self.poll_batch()?.frames)
	}

	pub fn poll_batch(&mut self) -> anyhow::Result<IfacialMocapPollBatch> {
		match self.config.transport {
			IfacialMocapTransport::Udp => Ok(self.poll_udp()),
			IfacialMocapTransport::Tcp => self.poll_tcp(),
		}
	}

	fn bind_udp(&mut self) -> anyhow::Result<()> {
		let socket = UdpSocket::bind(self.config.bind_addr)?;
		socket.set_nonblocking(true)?;
		if let (Some(remote_addr), Some(command)) = (self.config.remote_addr, self.config.start_command.as_deref()) {
			socket.send_to(command.as_bytes(), remote_addr)?;
		}
		self.udp_socket = Some(socket);
		Ok(())
	}

	fn connect_tcp(&mut self) -> anyhow::Result<()> {
		let remote_addr = self
			.config
			.remote_addr
			.ok_or_else(|| anyhow::anyhow!("TCP mode requires remote_addr"))?;
		let stream = TcpStream::connect(remote_addr)?;
		stream.set_nonblocking(true)?;
		self.tcp_stream = Some(stream);
		self.tcp_reconnect_after = None;
		Ok(())
	}

	fn poll_udp(&mut self) -> IfacialMocapPollBatch {
		let mut batch = IfacialMocapPollBatch::default();
		let Some(socket) = self.udp_socket.as_ref().and_then(|socket| socket.try_clone().ok()) else {
			return batch;
		};

		let mut receives = 0;
		loop {
			match socket.recv_from(&mut self.receive_buffer) {
				Ok((len, _addr)) => {
					receives += 1;
					self.parse_payload_bytes(&mut batch, &self.receive_buffer[..len]);
					if receives >= MAX_RECEIVES_PER_POLL {
						break;
					}
				}
				Err(error) if error.kind() == ErrorKind::WouldBlock => break,
				Err(error) => {
					push_decode_error(&mut batch, format!("UDP receive failed: {error}"));
					break;
				}
			}
		}
		batch
	}

	fn poll_tcp(&mut self) -> anyhow::Result<IfacialMocapPollBatch> {
		let mut batch = IfacialMocapPollBatch::default();
		if self.tcp_stream.is_none() && self.tcp_reconnect_after.is_some_and(|retry_at| Instant::now() >= retry_at) {
			self.tcp_reconnect_after = Some(Instant::now() + TCP_RECONNECT_DELAY);
			if let Err(error) = self.connect_tcp() {
				push_decode_error(&mut batch, format!("TCP reconnect failed: {error}"));
			}
		}
		let Some(mut stream) = self.tcp_stream.as_ref().and_then(|stream| stream.try_clone().ok()) else {
			return Ok(batch);
		};

		let mut reads = 0;
		loop {
			match stream.read(&mut self.tcp_read_buffer) {
				Ok(0) => {
					self.tcp_stream = None;
					self.tcp_reconnect_after = Some(Instant::now() + TCP_RECONNECT_DELAY);
					push_decode_error(&mut batch, "TCP stream closed by peer".to_string());
					break;
				}
				Ok(len) => {
					reads += 1;
					self.tcp_reassembly_buffer.extend_from_slice(&self.tcp_read_buffer[..len]);
					self.trim_tcp_reassembly_buffer(&mut batch);
					self.parse_reassembled_tcp_frames(&mut batch);
					if reads >= MAX_RECEIVES_PER_POLL {
						break;
					}
				}
				Err(error) if error.kind() == ErrorKind::WouldBlock => break,
				Err(error) => {
					push_decode_error(&mut batch, format!("TCP receive failed: {error}"));
					break;
				}
			}
		}
		Ok(batch)
	}

	fn parse_payload_bytes(&self, batch: &mut IfacialMocapPollBatch, bytes: &[u8]) {
		let payload = normalize_payload(bytes);
		if payload.is_empty()
			|| self
				.config
				.start_command
				.as_deref()
				.is_some_and(|command| payload.eq_ignore_ascii_case(command.trim()))
		{
			return;
		}
		match parse_ifacialmocap_frame(payload, &self.config.source_id, now_unix_ns()) {
			Ok(frame) => batch.frames.push(frame),
			Err(error) => push_decode_error(batch, error.to_string()),
		}
	}

	fn trim_tcp_reassembly_buffer(&mut self, batch: &mut IfacialMocapPollBatch) {
		if self.tcp_reassembly_buffer.len() <= TCP_REASSEMBLY_MAX_BYTES {
			return;
		}
		let overflow = self.tcp_reassembly_buffer.len() - TCP_REASSEMBLY_MAX_BYTES;
		self.tcp_reassembly_buffer.drain(..overflow);
		push_decode_error(batch, format!("TCP reassembly buffer overflow: dropped {overflow} byte(s)"));
	}

	fn parse_reassembled_tcp_frames(&mut self, batch: &mut IfacialMocapPollBatch) {
		while let Some(raw_frame) = take_reassembled_tcp_frame(&mut self.tcp_reassembly_buffer) {
			self.parse_payload_bytes(batch, &raw_frame);
		}
	}
}

fn take_reassembled_tcp_frame(buffer: &mut Vec<u8>) -> Option<Vec<u8>> {
	let delimiter_start = find_tcp_frame_delimiter(buffer)?;
	let delimiter_len = tcp_delimiter_len(&buffer[delimiter_start..]);
	let mut raw_frame = buffer.drain(..delimiter_start + delimiter_len).collect::<Vec<_>>();
	raw_frame.truncate(delimiter_start);
	Some(raw_frame)
}

pub fn parse_ifacialmocap_frame(packet: &str, source_id: &str, received_timestamp_ns: u64) -> anyhow::Result<IfacialMocapFrame> {
	let mut head = None;
	let mut left_eye = None;
	let mut right_eye = None;
	let mut confidence = 1.0_f32;
	let mut expressions = Vec::new();

	for segment in packet.split('|') {
		let trimmed = segment.trim();
		if trimmed.is_empty() {
			continue;
		}
		let normalized = trimmed.trim_start_matches(['=', '/', ':', ';', ',']).trim();
		let Some((field_name, raw_value)) = normalized.split_once('#') else {
			if let Some((name, value)) = parse_blendshape_segment(normalized) {
				push_expression_if_supported(&mut expressions, name, value);
			}
			continue;
		};
		let field_name = field_name.trim();
		let raw_value = raw_value.trim();

		if field_name.eq_ignore_ascii_case("head") {
			head = Some(parse_triplet(raw_value)?);
		} else if field_name.eq_ignore_ascii_case("leftEye") {
			left_eye = Some(parse_triplet(raw_value)?);
		} else if field_name.eq_ignore_ascii_case("rightEye") {
			right_eye = Some(parse_triplet(raw_value)?);
		} else if field_name.eq_ignore_ascii_case("confidence") {
			confidence = parse_finite_f32(raw_value).unwrap_or(confidence).clamp(0.0, 1.0);
		} else if let Some(value) = parse_finite_f32(raw_value) {
			push_expression_if_supported(
				&mut expressions,
				normalize_expression_name(field_name),
				normalize_blendshape_value(value),
			);
		}
	}

	Ok(IfacialMocapFrame {
		source_id: source_id.to_string(),
		received_timestamp_ns,
		head: head.ok_or_else(|| anyhow::anyhow!("head field is missing"))?,
		left_eye: left_eye.ok_or_else(|| anyhow::anyhow!("leftEye field is missing"))?,
		right_eye: right_eye.ok_or_else(|| anyhow::anyhow!("rightEye field is missing"))?,
		confidence,
		expressions,
	})
}

fn parse_triplet(raw: &str) -> anyhow::Result<EulerDeg> {
	let mut values = raw.split(',').map(str::trim);
	let pitch = parse_next_triplet_value(&mut values, raw, "x")?;
	let yaw = parse_next_triplet_value(&mut values, raw, "y")?;
	let roll = parse_next_triplet_value(&mut values, raw, "z")?;
	Ok(EulerDeg { yaw, pitch, roll })
}

fn parse_next_triplet_value<'a>(values: &mut impl Iterator<Item = &'a str>, raw: &str, label: &str) -> anyhow::Result<f32> {
	values
		.next()
		.ok_or_else(|| anyhow::anyhow!("invalid triplet '{raw}': missing {label}"))?
		.parse::<f32>()
		.map_err(|error| anyhow::anyhow!("invalid triplet '{raw}': {error}"))
		.and_then(|value| {
			value
				.is_finite()
				.then_some(value)
				.ok_or_else(|| anyhow::anyhow!("invalid triplet '{raw}': {label} is not finite"))
		})
}

fn parse_finite_f32(raw: &str) -> Option<f32> {
	let value = raw.parse::<f32>().ok()?;
	value.is_finite().then_some(value)
}

fn normalize_payload(bytes: &[u8]) -> &str {
	std::str::from_utf8(bytes)
		.unwrap_or("")
		.trim_matches(|character| matches!(character, '\r' | '\n' | '\0'))
		.trim()
}

fn find_tcp_frame_delimiter(bytes: &[u8]) -> Option<usize> {
	if let Some(index) = find_subslice(bytes, TCP_FRAME_DELIMITER.as_bytes()) {
		return Some(index);
	}
	bytes.iter().position(|byte| matches!(*byte, b'\n' | b'\0' | b'\r'))
}

fn tcp_delimiter_len(bytes: &[u8]) -> usize {
	if bytes.starts_with(TCP_FRAME_DELIMITER.as_bytes()) {
		TCP_FRAME_DELIMITER.len()
	} else {
		1
	}
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
	if needle.is_empty() || haystack.len() < needle.len() {
		return None;
	}
	haystack.windows(needle.len()).position(|window| window == needle)
}

fn parse_blendshape_segment(segment: &str) -> Option<(String, f32)> {
	let (name, raw_value) = if let Some((name, raw_value)) = segment.split_once('&') {
		(name.trim(), raw_value.trim())
	} else {
		let (name, raw_value) = segment.rsplit_once('-')?;
		(name.trim(), raw_value.trim())
	};
	if name.is_empty() {
		return None;
	}
	let value = parse_finite_f32(raw_value)?;
	Some((normalize_expression_name(name), normalize_blendshape_value(value)))
}

fn normalize_expression_name(name: &str) -> String {
	let trimmed = name.trim();
	if let Some(base) = trimmed.strip_suffix("Left") {
		return format!("{base}Left");
	}
	if let Some(base) = trimmed.strip_suffix("Right") {
		return format!("{base}Right");
	}
	if let Some(base) = trimmed.strip_suffix("_L") {
		return format!("{base}Left");
	}
	if let Some(base) = trimmed.strip_suffix("_R") {
		return format!("{base}Right");
	}
	trimmed.to_string()
}

fn push_expression_if_supported(expressions: &mut Vec<(String, f32)>, name: String, value: f32) {
	if is_supported_expression_name(&name) {
		expressions.push((name, value));
	}
}

fn is_supported_expression_name(name: &str) -> bool {
	PERFECT_SYNC_EXPRESSION_NAMES.contains(&name)
}

#[derive(Clone, Copy, Debug)]
struct ExpressionRoute {
	target: &'static str,
	source: &'static str,
	scale: f32,
	offset: f32,
}

impl ExpressionRoute {
	fn apply(self, value: f32) -> f32 {
		let deadzone = neutral_expression_deadzone(self.source);
		if value <= deadzone || deadzone >= 1.0 {
			return 0.0;
		}
		let normalized = (value - deadzone) / (1.0 - deadzone);
		(normalized * self.scale + self.offset.min(0.0)).clamp(0.0, 1.0)
	}
}

struct ExpressionLookup<'a> {
	values: HashMap<&'a str, f32>,
}

impl<'a> ExpressionLookup<'a> {
	fn new(expressions: &'a [(String, f32)]) -> Self {
		Self {
			values: expressions.iter().map(|(name, value)| (name.as_str(), *value)).collect(),
		}
	}

	fn get(&self, name: &str) -> Option<f32> {
		self.values.get(name).copied().or_else(|| {
			self.values
				.iter()
				.find(|(expression_name, _)| expression_name.eq_ignore_ascii_case(name))
				.map(|(_, value)| *value)
		})
	}
}

fn output_expression_samples(expressions: &ExpressionLookup<'_>) -> Vec<(String, f32)> {
	// A sparse packet cannot support the calibrated multivariate mouth mapping.
	// Missing jaw is not a closed jaw: synthesizing one would seize the mic gate.
	let full_mouth = mouth_reference_source_names().iter().all(|name| expressions.get(name).is_some());
	WAIDAYO_EXPRESSION_ROUTES
		.iter()
		.filter_map(|route| {
			(full_mouth || !is_mouth_reference_target(route.target))
				.then(|| reference_expression_value(route.target, expressions))
				.flatten()
				.or_else(|| routed_expression_input_value(expressions, route.source).map(|value| route.apply(value)))
				.map(|value| (route.target.to_string(), value))
		})
		.collect()
}

fn routed_expression_input_value(expressions: &ExpressionLookup<'_>, name: &str) -> Option<f32> {
	expressions.get(name)
}

fn expression_output_value(expressions: &[(String, f32)], target_name: &str) -> Option<f32> {
	expressions
		.iter()
		.find(|(name, _)| name.eq_ignore_ascii_case(target_name))
		.map(|(_, value)| *value)
}

fn reference_expression_value(target_name: &str, expressions: &ExpressionLookup<'_>) -> Option<f32> {
	if is_mouth_reference_target(target_name) && !has_mouth_reference_activity(expressions) {
		return has_mouth_reference_input(expressions).then_some(0.0);
	}
	match target_name {
		"JawOpen" => Some(linear_reference_expression(
			expressions,
			0.0193575,
			&[
				("mouthPucker", 0.895732),
				("mouthShrugLower", -0.834260),
				("mouthUpperUpRight", -0.813287),
				("mouthUpperUpLeft", 0.806331),
				("mouthStretchRight", 0.687600),
				("jawForward", 0.685263),
				("mouthPressRight", -0.673926),
				("cheekSquintLeft", -0.628695),
				("mouthShrugUpper", 0.620638),
				("cheekSquintRight", 0.605881),
				("mouthDimpleLeft", 0.287633),
				("mouthDimpleRight", 0.256968),
			],
		)),
		"MouthClose" => Some(
			(linear_reference_expression(
				expressions,
				0.0542856,
				&[
					("mouthPucker", 0.991320),
					("mouthStretchLeft", -0.694120),
					("mouthShrugLower", -0.641695),
					("jawForward", 0.624090),
					("mouthStretchRight", 0.610927),
					("mouthUpperUpRight", -0.445962),
					("mouthDimpleLeft", 0.427641),
					("mouthPressLeft", -0.402367),
					("cheekSquintRight", 0.383662),
					("mouthRollLower", 0.296870),
					("mouthDimpleRight", 0.269139),
					("mouthUpperUpLeft", 0.189510),
				],
			) * 0.35)
				.clamp(0.0, 1.0),
		),
		"MouthFunnel" => Some(
			(linear_reference_expression(
				expressions,
				0.016428,
				&[
					("mouthLowerDownRight", -0.779802),
					("mouthPressLeft", -0.692941),
					("jawForward", 0.681390),
					("mouthLowerDownLeft", 0.583915),
					("mouthPucker", 0.574089),
					("mouthShrugLower", -0.470701),
					("mouthPressRight", 0.409697),
					("mouthDimpleRight", 0.376845),
					("cheekSquintRight", 0.364146),
					("cheekSquintLeft", 0.301663),
					("mouthShrugUpper", 0.223403),
					("mouthStretchRight", 0.198249),
				],
			) * 0.33)
				.clamp(0.0, 1.0),
		),
		"MouthPucker" => Some(linear_reference_expression(
			expressions,
			-0.0440393,
			&[
				("mouthPucker", 1.047_88),
				("mouthDimpleRight", 0.583544),
				("mouthShrugLower", -0.522829),
				("mouthShrugUpper", 0.422763),
				("mouthPressLeft", -0.303711),
				("mouthDimpleLeft", -0.257891),
				("cheekSquintLeft", 0.174118),
				("mouthPressRight", 0.170328),
				("jawForward", 0.151967),
				("mouthStretchLeft", -0.129068),
				("mouthRollLower", 0.123525),
				("mouthStretchRight", 0.110059),
			],
		)),
		"MouthLowerDownLeft" => Some(linear_reference_expression(
			expressions,
			0.0988282,
			&[
				("mouthStretchLeft", 0.951173),
				("cheekSquintRight", 0.712863),
				("mouthShrugLower", -0.640984),
				("mouthStretchRight", -0.638482),
				("mouthLowerDownRight", 0.460380),
				("cheekSquintLeft", -0.420251),
				("mouthDimpleRight", -0.397521),
				("jawForward", 0.381497),
				("mouthUpperUpRight", -0.348055),
				("mouthDimpleLeft", 0.259369),
				("mouthLowerDownLeft", 0.209532),
				("mouthPressRight", 0.195917),
			],
		)),
		"MouthLowerDownRight" => Some(linear_reference_expression(
			expressions,
			0.0479514,
			&[
				("mouthLowerDownRight", 0.786781),
				("mouthStretchLeft", 0.740279),
				("cheekSquintRight", 0.442464),
				("mouthPressRight", 0.421028),
				("mouthUpperUpLeft", -0.406526),
				("mouthPressLeft", -0.394606),
				("mouthShrugLower", -0.372652),
				("jawForward", 0.364607),
				("mouthStretchRight", -0.354547),
				("mouthDimpleRight", -0.268101),
				("cheekSquintLeft", -0.234518),
				("mouthSmileRight", 0.165545),
			],
		)),
		"MouthUpperUpLeft" => Some(linear_reference_expression(
			expressions,
			0.0579641,
			&[
				("mouthUpperUpLeft", 0.660409),
				("cheekSquintRight", 0.514395),
				("mouthShrugUpper", -0.457388),
				("jawForward", -0.421338),
				("mouthPressLeft", 0.384614),
				("mouthStretchLeft", 0.382888),
				("mouthDimpleRight", -0.285681),
				("mouthStretchRight", -0.253365),
				("mouthUpperUpRight", -0.215084),
				("mouthPucker", -0.185683),
				("mouthPressRight", -0.174403),
				("cheekSquintLeft", 0.171233),
			],
		)),
		"MouthUpperUpRight" => Some(linear_reference_expression(
			expressions,
			-0.0432926,
			&[
				("mouthShrugUpper", -0.808661),
				("cheekSquintRight", 0.760106),
				("mouthDimpleLeft", -0.718591),
				("mouthShrugLower", 0.508648),
				("jawForward", -0.405385),
				("mouthUpperUpRight", 0.365672),
				("mouthStretchLeft", 0.343098),
				("mouthDimpleRight", 0.213314),
				("mouthRollLower", 0.177719),
				("mouthLowerDownLeft", 0.174027),
				("cheekSquintLeft", -0.169373),
				("mouthPressRight", 0.143459),
			],
		)),
		_ => None,
	}
}

fn is_mouth_reference_target(target_name: &str) -> bool {
	matches!(
		target_name,
		"JawOpen"
			| "MouthClose"
			| "MouthFunnel"
			| "MouthPucker"
			| "MouthLowerDownLeft"
			| "MouthLowerDownRight"
			| "MouthUpperUpLeft"
			| "MouthUpperUpRight"
	)
}

fn has_mouth_reference_activity(expressions: &ExpressionLookup<'_>) -> bool {
	mouth_reference_source_names()
		.iter()
		.any(|name| routed_expression_input_value(expressions, name).is_some_and(|value| value > neutral_expression_deadzone(name) + 0.03))
}

fn has_mouth_reference_input(expressions: &ExpressionLookup<'_>) -> bool {
	mouth_reference_source_names()
		.iter()
		.any(|name| routed_expression_input_value(expressions, name).is_some())
}

fn mouth_reference_source_names() -> &'static [&'static str] {
	&[
		"jawOpen",
		"mouthClose",
		"mouthFunnel",
		"mouthPucker",
		"mouthLowerDownLeft",
		"mouthLowerDownRight",
		"mouthUpperUpLeft",
		"mouthUpperUpRight",
		"mouthStretchLeft",
		"mouthStretchRight",
		"mouthPressLeft",
		"mouthPressRight",
	]
}

fn linear_reference_expression(expressions: &ExpressionLookup<'_>, intercept: f32, terms: &[(&str, f32)]) -> f32 {
	let mut value = intercept;
	for (name, coefficient) in terms {
		value += routed_expression_input_value(expressions, name).unwrap_or(0.0) * coefficient;
	}
	value.clamp(0.0, 1.0)
}

fn neutral_expression_deadzone(source: &str) -> f32 {
	match source {
		"browDownLeft" => 0.08,
		"browDownRight" => 0.07,
		"browInnerUp" => 0.17,
		"cheekPuff" => 0.15,
		"cheekSquintLeft" | "cheekSquintRight" => 0.05,
		"eyeBlinkLeft" | "eyeBlinkRight" => 0.20,
		"eyeLookDownLeft" | "eyeLookDownRight" | "eyeLookInLeft" | "eyeLookInRight" | "eyeLookOutLeft" | "eyeLookOutRight"
		| "eyeLookUpLeft" | "eyeLookUpRight" => 1.0,
		"eyeSquintLeft" | "eyeSquintRight" => 0.05,
		"jawForward" => 0.04,
		"jawLeft" => 1.0,
		"jawOpen" => 0.08,
		"mouthClose" => 0.08,
		"mouthDimpleLeft" => 0.05,
		"mouthDimpleRight" => 0.06,
		"mouthFrownLeft" => 0.10,
		"mouthFrownRight" => 0.13,
		"mouthFunnel" => 0.06,
		"mouthLeft" => 0.03,
		"mouthLowerDownLeft" => 0.11,
		"mouthLowerDownRight" => 0.10,
		"mouthPressLeft" | "mouthPressRight" => 0.15,
		"mouthPucker" => 0.20,
		"mouthRollLower" => 0.11,
		"mouthRollUpper" => 0.04,
		"mouthShrugLower" => 0.15,
		"mouthShrugUpper" => 0.10,
		"mouthStretchLeft" | "mouthStretchRight" => 0.20,
		"mouthUpperUpLeft" => 0.05,
		"mouthUpperUpRight" => 0.06,
		"noseSneerLeft" => 0.16,
		"noseSneerRight" => 0.19,
		_ => 0.0,
	}
}

const PERFECT_SYNC_EXPRESSION_NAMES: &[&str] = &[
	"browDownLeft",
	"browDownRight",
	"browInnerUp",
	"browOuterUpLeft",
	"browOuterUpRight",
	"cheekPuff",
	"cheekSquintLeft",
	"cheekSquintRight",
	"eyeBlinkLeft",
	"eyeBlinkRight",
	"eyeLookDownLeft",
	"eyeLookDownRight",
	"eyeLookInLeft",
	"eyeLookInRight",
	"eyeLookOutLeft",
	"eyeLookOutRight",
	"eyeLookUpLeft",
	"eyeLookUpRight",
	"eyeSquintLeft",
	"eyeSquintRight",
	"eyeWideLeft",
	"eyeWideRight",
	"jawForward",
	"jawLeft",
	"jawOpen",
	"jawRight",
	"mouthClose",
	"mouthDimpleLeft",
	"mouthDimpleRight",
	"mouthFrownLeft",
	"mouthFrownRight",
	"mouthFunnel",
	"mouthLeft",
	"mouthLowerDownLeft",
	"mouthLowerDownRight",
	"mouthPressLeft",
	"mouthPressRight",
	"mouthPucker",
	"mouthRight",
	"mouthRollLower",
	"mouthRollUpper",
	"mouthShrugLower",
	"mouthShrugUpper",
	"mouthSmileLeft",
	"mouthSmileRight",
	"mouthStretchLeft",
	"mouthStretchRight",
	"mouthUpperUpLeft",
	"mouthUpperUpRight",
	"noseSneerLeft",
	"noseSneerRight",
	"tongueOut",
];

const WAIDAYO_EXPRESSION_ROUTES: &[ExpressionRoute] = &[
	ExpressionRoute {
		target: "BrowDownLeft",
		source: "browDownLeft",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "BrowDownRight",
		source: "browDownRight",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "BrowInnerUp",
		source: "browInnerUp",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "BrowOuterUpLeft",
		source: "browOuterUpLeft",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "BrowOuterUpRight",
		source: "browOuterUpRight",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "CheekPuff",
		source: "cheekPuff",
		scale: 0.45,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "CheekSquintLeft",
		source: "cheekSquintLeft",
		scale: 1.55,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "CheekSquintRight",
		source: "cheekSquintRight",
		scale: 1.35,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "EyeBlinkLeft",
		source: "eyeBlinkLeft",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "EyeBlinkRight",
		source: "eyeBlinkRight",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "EyeLookDownLeft",
		source: "eyeLookDownLeft",
		scale: 0.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "EyeLookDownRight",
		source: "eyeLookDownRight",
		scale: 0.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "EyeLookInLeft",
		source: "eyeLookInLeft",
		scale: 0.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "EyeLookInRight",
		source: "eyeLookInRight",
		scale: 0.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "EyeLookOutLeft",
		source: "eyeLookOutLeft",
		scale: 0.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "EyeLookOutRight",
		source: "eyeLookOutRight",
		scale: 0.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "EyeLookUpLeft",
		source: "eyeLookUpLeft",
		scale: 0.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "EyeLookUpRight",
		source: "eyeLookUpRight",
		scale: 0.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "EyeSquintLeft",
		source: "eyeSquintLeft",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "EyeSquintRight",
		source: "eyeSquintRight",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "EyeWideLeft",
		source: "eyeWideLeft",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "EyeWideRight",
		source: "eyeWideRight",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "JawForward",
		source: "jawForward",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "JawLeft",
		source: "jawLeft",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "JawOpen",
		source: "jawOpen",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "JawRight",
		source: "jawRight",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthClose",
		source: "mouthClose",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthDimpleLeft",
		source: "mouthDimpleLeft",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthDimpleRight",
		source: "mouthDimpleRight",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthFrownLeft",
		source: "mouthFrownLeft",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthFrownRight",
		source: "mouthFrownRight",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthFunnel",
		source: "mouthFunnel",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthLeft",
		source: "mouthLeft",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthLowerDownLeft",
		source: "mouthLowerDownLeft",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthLowerDownRight",
		source: "mouthLowerDownRight",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthPressLeft",
		source: "mouthPressLeft",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthPressRight",
		source: "mouthPressRight",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthPucker",
		source: "mouthPucker",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthRight",
		source: "mouthRight",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthRollLower",
		source: "mouthRollLower",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthRollUpper",
		source: "mouthRollUpper",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthShrugLower",
		source: "mouthShrugLower",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthShrugUpper",
		source: "mouthShrugUpper",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthSmileLeft",
		source: "mouthSmileLeft",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthSmileRight",
		source: "mouthSmileRight",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthStretchLeft",
		source: "mouthStretchLeft",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthStretchRight",
		source: "mouthStretchRight",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthUpperUpLeft",
		source: "mouthUpperUpLeft",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "MouthUpperUpRight",
		source: "mouthUpperUpRight",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "NoseSneerLeft",
		source: "noseSneerLeft",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "NoseSneerRight",
		source: "noseSneerRight",
		scale: 1.0,
		offset: 0.0,
	},
	ExpressionRoute {
		target: "TongueOut",
		source: "tongueOut",
		scale: 1.0,
		offset: 0.0,
	},
];

fn normalize_blendshape_value(value: f32) -> f32 {
	if value.is_finite() {
		if value.abs() > 1.0 {
			(value / 100.0).clamp(-1.0, 1.0)
		} else {
			value.clamp(-1.0, 1.0)
		}
	} else {
		0.0
	}
}

fn push_decode_error(batch: &mut IfacialMocapPollBatch, message: String) {
	batch.decode_errors = batch.decode_errors.saturating_add(1);
	if batch.decode_error_examples.len() < 3 {
		batch.decode_error_examples.push(message);
	}
}

fn tracking_state(confidence: f32) -> TrackingState {
	if confidence > 0.2 {
		TrackingState::Valid
	} else {
		TrackingState::Lost
	}
}

fn transform_from_euler(euler: EulerDeg) -> TransformSample {
	TransformSample {
		translation: None,
		rotation: Some(quat_from_euler_yxz(
			euler.yaw.to_radians(),
			euler.pitch.to_radians(),
			euler.roll.to_radians(),
		)),
		scale: None,
		linear_velocity: None,
		angular_velocity: None,
	}
}

fn bone_sample(bone: HumanoidBone, euler: EulerDeg, confidence: f32, source_index: Option<u16>) -> BoneSample {
	BoneSample {
		bone,
		transform: transform_from_euler(euler),
		confidence,
		source_index,
		state: SampleState::Valid,
	}
}

fn gaze_from_euler(euler: EulerDeg, confidence: f32) -> GazeSample {
	let yaw = euler.yaw.to_radians();
	let pitch = euler.pitch.to_radians();
	GazeSample {
		origin: None,
		direction: Vec3f {
			x: yaw.sin() * pitch.cos(),
			// 骨と同じ決まりで、x の正の回転は下を向く。
			y: -pitch.sin(),
			z: yaw.cos() * pitch.cos(),
		},
		target: None,
		confidence,
		source_index: Some(0),
	}
}

fn conditioned_eye_euler(euler: EulerDeg) -> EulerDeg {
	EulerDeg {
		yaw: conditioned_eye_angle(euler.yaw),
		pitch: conditioned_eye_angle(euler.pitch),
		roll: 0.0,
	}
}

fn conditioned_eye_angle(angle: f32) -> f32 {
	if angle.abs() <= IFACIALMOCAP_EYE_ROTATION_DEADZONE_DEG {
		0.0
	} else {
		(angle * IFACIALMOCAP_EYE_ROTATION_SCALE).clamp(-IFACIALMOCAP_EYE_ROTATION_CLAMP_DEG, IFACIALMOCAP_EYE_ROTATION_CLAMP_DEG)
	}
}

fn mirror_euler_left_right(euler: EulerDeg) -> EulerDeg {
	EulerDeg {
		yaw: -euler.yaw,
		pitch: euler.pitch,
		roll: -euler.roll,
	}
}

fn average_euler(left: EulerDeg, right: EulerDeg) -> EulerDeg {
	EulerDeg {
		yaw: (left.yaw + right.yaw) * 0.5,
		pitch: (left.pitch + right.pitch) * 0.5,
		roll: (left.roll + right.roll) * 0.5,
	}
}

fn push_scalar_signal(frame: &mut UNMotionFrame, name: impl Into<String>, value: f32, confidence: f32, source_index: Option<u16>) {
	frame.signals.push(MotionSignal {
		name: name.into(),
		value: MotionSignalValue::Scalar(value),
		confidence,
		source_index,
		state: SampleState::Valid,
	});
}

fn quat_from_euler_yxz(yaw: f32, pitch: f32, roll: f32) -> Quatf {
	let (sy, cy) = (yaw * 0.5).sin_cos();
	let (sx, cx) = (pitch * 0.5).sin_cos();
	let (sz, cz) = (roll * 0.5).sin_cos();
	let y = Quatf {
		x: 0.0,
		y: sy,
		z: 0.0,
		w: cy,
	};
	let x = Quatf {
		x: sx,
		y: 0.0,
		z: 0.0,
		w: cx,
	};
	let z = Quatf {
		x: 0.0,
		y: 0.0,
		z: sz,
		w: cz,
	};
	quat_normalize(quat_mul(quat_mul(y, x), z))
}

fn quat_mul(a: Quatf, b: Quatf) -> Quatf {
	Quatf {
		x: a.w * b.x + a.x * b.w + a.y * b.z - a.z * b.y,
		y: a.w * b.y - a.x * b.z + a.y * b.w + a.z * b.x,
		z: a.w * b.z + a.x * b.y - a.y * b.x + a.z * b.w,
		w: a.w * b.w - a.x * b.x - a.y * b.y - a.z * b.z,
	}
}

fn quat_normalize(q: Quatf) -> Quatf {
	let len = (q.x * q.x + q.y * q.y + q.z * q.z + q.w * q.w).sqrt();
	if len > 0.0 && len.is_finite() {
		Quatf {
			x: q.x / len,
			y: q.y / len,
			z: q.z / len,
			w: q.w / len,
		}
	} else {
		Quatf {
			x: 0.0,
			y: 0.0,
			z: 0.0,
			w: 1.0,
		}
	}
}

fn now_unix_ns() -> u64 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|duration| duration.as_nanos() as u64)
		.unwrap_or(0)
}

pub fn resolve_socket_addr(addr: impl ToSocketAddrs) -> anyhow::Result<SocketAddr> {
	addr.to_socket_addrs()?
		.next()
		.ok_or_else(|| anyhow::anyhow!("address did not resolve"))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn tcp_reassembly_extracts_one_frame_and_delimiter_per_pass() {
		let mut buffer = format!("first{TCP_FRAME_DELIMITER}second\npartial").into_bytes();

		assert_eq!(take_reassembled_tcp_frame(&mut buffer), Some(b"first".to_vec()));
		assert_eq!(take_reassembled_tcp_frame(&mut buffer), Some(b"second".to_vec()));
		assert_eq!(take_reassembled_tcp_frame(&mut buffer), None);
		assert_eq!(buffer, b"partial");
	}
	use std::io::Write;
	use std::net::TcpListener;
	use std::thread;
	use std::time::Duration;

	#[test]
	fn parses_head_eyes_confidence_and_expressions() {
		let packet = "head#2.5,-1.5,0.4|leftEye#1.2,-0.4,0.0|rightEye#1.6,-0.6,0.0|eyeBlinkLeft#0.7|mouthSmile_R-65|confidence#0.92";

		let frame = parse_ifacialmocap_frame(packet, "ifm:test", 1234).expect("parse");

		assert_eq!(frame.source_id, "ifm:test");
		assert_eq!(frame.head.pitch, 2.5);
		assert_eq!(frame.head.yaw, -1.5);
		assert_eq!(frame.left_eye.pitch, 1.2);
		assert_eq!(frame.left_eye.yaw, -0.4);
		assert_eq!(frame.confidence, 0.92);
		assert_eq!(
			frame.expressions,
			vec![("eyeBlinkLeft".to_string(), 0.7), ("mouthSmileRight".to_string(), 0.65)]
		);
	}

	#[test]
	fn rejects_non_finite_tracking_values() {
		let invalid_head = "head#NaN,0,0|leftEye#0,0,0|rightEye#0,0,0";
		assert!(parse_ifacialmocap_frame(invalid_head, "ifm:test", 1).is_err());

		let packet = "head#0,0,0|leftEye#0,0,0|rightEye#0,0,0|confidence#NaN|jawOpen#inf";
		let frame = parse_ifacialmocap_frame(packet, "ifm:test", 1).expect("parse finite fields");
		assert_eq!(frame.confidence, 1.0);
		assert!(frame.expressions.iter().all(|(name, _)| name != "jawOpen"));
	}

	#[test]
	fn parses_facemotion3d_v2_ampersand_blendshapes() {
		let packet = "mouthSmile_R & -25|head#2.5,-1.5,0.4|leftEye#1.2,-0.4,0.0|rightEye#1.6,-0.6,0.0";

		let frame = parse_ifacialmocap_frame(packet, "ifm:test", 1234).expect("parse");

		assert_eq!(frame.expressions, vec![("mouthSmileRight".to_string(), -0.25)]);
	}

	#[test]
	fn drops_control_and_unknown_expression_fields() {
		let packet = "trackingStatus-1|hapihapi-100|tongueOut-25|mouthSmile_R-65|head#0.0,0.0,0.0|leftEye#0.0,0.0,0.0|rightEye#0.0,0.0,0.0";

		let frame = parse_ifacialmocap_frame(packet, "ifm:test", 1234).expect("parse");

		assert_eq!(
			frame.expressions,
			vec![("tongueOut".to_string(), 0.25), ("mouthSmileRight".to_string(), 0.65)]
		);
	}

	/// 実機の記録: 本人の左を見ると `eyeLookOut_L` と `leftEye` の y が正、上を見ると x が負。
	#[test]
	fn a_real_gaze_points_up_and_to_the_left_of_the_subject() {
		let packet = "eyeLookOut_L-15|eyeLookIn_R-25|eyeLookUp_L-14|head#0,0,0|rightEye#-3.62,9.10,-0.58|leftEye#-3.68,5.47,-0.35";
		let frame = parse_ifacialmocap_frame(packet, "ifm:test", 1).unwrap().to_unmotion_frame(1);
		let eyes = frame.eyes.unwrap();
		let (left, right) = (eyes.left_gaze.unwrap().direction, eyes.right_gaze.unwrap().direction);
		for d in [left, right] {
			assert!(d.x < -0.02 && d.y > 0.02 && d.z > 0.9, "{d:?}");
		}
		// 縮めるのは骨だけ。
		assert!((right.x.asin().to_degrees() + 9.10).abs() < 0.05, "{right:?}");
		assert!(right.x < left.x, "each eye keeps its own side");
	}

	#[test]
	fn accepts_prefixed_head_segment() {
		let packet = "=head#2.5,-1.5,0.4|leftEye#1.2,-0.4,0.0|rightEye#1.6,-0.6,0.0";

		let frame = parse_ifacialmocap_frame(packet, "ifm:test", 1).expect("parse");

		assert_eq!(frame.head.roll, 0.4);
	}

	#[test]
	fn maps_ifacialmocap_xyz_rotation_to_pitch_yaw_roll() {
		let packet = "head#10.0,20.0,30.0|leftEye#1.0,2.0,3.0|rightEye#4.0,5.0,6.0";

		let frame = parse_ifacialmocap_frame(packet, "ifm:test", 1).expect("parse");

		assert_eq!(
			frame.head,
			EulerDeg {
				pitch: 10.0,
				yaw: 20.0,
				roll: 30.0
			}
		);
		assert_eq!(
			frame.left_eye,
			EulerDeg {
				pitch: 1.0,
				yaw: 2.0,
				roll: 3.0
			}
		);
		let unmotion = frame.to_unmotion_frame(7);
		let head = unmotion
			.body
			.as_ref()
			.and_then(|body| body.humanoid.as_ref())
			.and_then(|humanoid| humanoid.bones.iter().find(|bone| bone.bone == HumanoidBone::Head))
			.and_then(|bone| bone.transform.rotation)
			.expect("head rotation");
		let pitch_only = parse_ifacialmocap_frame("head#10.0,0.0,0.0|leftEye#0.0,0.0,0.0|rightEye#0.0,0.0,0.0", "ifm:test", 1)
			.expect("parse")
			.to_unmotion_frame(8);
		let pitch_head = pitch_only
			.body
			.as_ref()
			.and_then(|body| body.humanoid.as_ref())
			.and_then(|humanoid| humanoid.bones.iter().find(|bone| bone.bone == HumanoidBone::Head))
			.and_then(|bone| bone.transform.rotation)
			.expect("pitch head rotation");
		assert!(head.x.abs() > 0.05, "combined x rotation should be present: {head:?}");
		assert!(pitch_head.x.abs() > 0.05, "x input should drive quaternion x/pitch: {pitch_head:?}");
		assert!(
			pitch_head.y.abs() < 1e-5,
			"x input should not drive quaternion y/yaw: {pitch_head:?}"
		);
	}

	#[test]
	fn emits_eye_look_once_as_eye_bones_not_face_expressions() {
		let packet =
			"eyeLookOut_L-80|eyeLookIn_R-75|eyeBlink_L-25|mouthSmile_R-65|head#0.0,0.0,0.0|leftEye#1.0,2.0,3.0|rightEye#4.0,5.0,6.0";

		let frame = parse_ifacialmocap_frame(packet, "ifm:test", 1).expect("parse").to_unmotion_frame(1);
		let face = frame.face.as_ref().expect("face");
		let names = face
			.expressions
			.iter()
			.map(|expression| expression.name.as_str())
			.collect::<Vec<_>>();

		assert_eq!(names, vec!["EyeBlinkLeft", "EyeLookInRight", "EyeLookOutLeft", "MouthSmileRight"]);
		assert!(frame.signals.iter().any(|signal| signal.name == "face.EyeLookOutLeft"));
		assert!(frame.signals.iter().any(|signal| signal.name == "eye.left.yaw"));
		assert!(
			frame
				.body
				.as_ref()
				.and_then(|body| body.humanoid.as_ref())
				.is_some_and(|humanoid| humanoid.bones.iter().any(|bone| bone.bone == HumanoidBone::LeftEye))
		);
	}

	#[test]
	fn sparse_mouth_preserves_measured_jaw_and_never_invents_it() {
		for (fields, expected) in [
			("mouthPucker#0.4", None),
			("jawOpen#0", Some(0.)),
			(
				"jawOpen#0.55|mouthClose#0|mouthFunnel#0|mouthPucker#0",
				Some((0.55f32 - 0.08) / 0.92),
			),
		] {
			let packet = format!("head#0,0,0|leftEye#0,0,0|rightEye#0,0,0|{fields}");
			let frame = parse_ifacialmocap_frame(&packet, "ifm:test", 1).unwrap().to_unmotion_frame(1);
			let actual = frame
				.face
				.unwrap()
				.expressions
				.into_iter()
				.find(|e| e.name == "JawOpen")
				.map(|e| e.value);
			assert_eq!(actual, expected);
		}
	}

	#[test]
	fn suppresses_neutral_mouth_and_eye_noise() {
		let packet = "jawOpen-7|mouthPucker-19|mouthLowerDown_L-10|mouthLowerDown_R-9|cheekPuff-13|eyeLookOut_L-100|eyeLookDown_R-100|eyeBlink_L-18|eyeBlink_R-18|head#0.0,0.0,0.0|leftEye#1.0,1.0,0.0|rightEye#-1.0,-1.0,0.0";

		let frame = parse_ifacialmocap_frame(packet, "ifm:test", 1).expect("parse").to_unmotion_frame(1);
		let face = frame.face.as_ref().expect("face");

		for name in [
			"JawOpen",
			"MouthClose",
			"MouthFunnel",
			"MouthLowerDownLeft",
			"MouthLowerDownRight",
			"CheekPuff",
			"EyeLookOutLeft",
			"EyeLookDownRight",
			"EyeBlinkLeft",
			"EyeBlinkRight",
		] {
			let value = face
				.expressions
				.iter()
				.find(|expression| expression.name == name)
				.map(|expression| expression.value)
				.unwrap_or(0.0);
			assert_eq!(value, 0.0, "{name} should be neutral-suppressed");
		}
		assert!(
			frame
				.signals
				.iter()
				.any(|signal| signal.name == "eye.left.yaw" && signal.value == MotionSignalValue::Scalar(0.0))
		);
	}

	#[test]
	fn preserves_cheek_puff_and_direct_open_mouth_shapes() {
		let packet = "jawOpen-80|mouthClose-90|mouthFunnel-90|mouthPucker-90|mouthPress_L-80|mouthPress_R-80|mouthLowerDown_L-80|mouthLowerDown_R-20|mouthUpperUp_L-70|mouthUpperUp_R-10|cheekPuff-80|head#0.0,0.0,0.0|leftEye#0.0,0.0,0.0|rightEye#0.0,0.0,0.0";

		let frame = parse_ifacialmocap_frame(packet, "ifm:test", 1).expect("parse").to_unmotion_frame(1);
		let face = frame.face.as_ref().expect("face");
		let value = |name: &str| {
			face.expressions
				.iter()
				.find(|expression| expression.name == name)
				.map(|expression| expression.value)
				.unwrap_or(0.0)
		};

		assert!(value("CheekPuff") > 0.3, "CheekPuff should remain active but VMC-scaled");
		for name in [
			"JawOpen",
			"MouthClose",
			"MouthFunnel",
			"MouthPucker",
			"MouthLowerDownLeft",
			"MouthLowerDownRight",
			"MouthUpperUpLeft",
			"MouthUpperUpRight",
		] {
			assert!((0.0..=1.0).contains(&value(name)), "{name} should stay clamped");
		}
	}

	#[test]
	fn requires_head_and_both_eyes() {
		let packet = "head#2.5,-1.5,0.4|leftEye#1.2,-0.4,0.0";

		let error = parse_ifacialmocap_frame(packet, "ifm:test", 1).expect_err("missing rightEye should fail");

		assert!(error.to_string().contains("rightEye field is missing"));
	}

	#[test]
	fn converts_to_unmotion_frame() {
		let packet = "head#2.5,-1.5,0.4|leftEye#1.2,-0.4,0.0|rightEye#1.6,-0.6,0.0|eyeBlinkLeft#0.7|confidence#0.92";
		let input = parse_ifacialmocap_frame(packet, "ifm:test", 1234).expect("parse");

		let frame = input.to_unmotion_frame(42);

		assert_eq!(frame.header.sequence, 42);
		assert_eq!(frame.sources[0].source_kind, MotionSourceKind::FaceId);
		assert_eq!(frame.face.as_ref().expect("face").expressions.len(), 1);
		assert_eq!(
			frame.body.as_ref().expect("body").humanoid.as_ref().expect("humanoid").bones.len(),
			3
		);
		assert!(frame.eyes.as_ref().expect("eyes").left_gaze.is_some());
		assert!(frame.signals.iter().any(|signal| signal.name == "face.EyeBlinkLeft"));
	}

	#[test]
	fn parses_real_ifacialmocap_udp_mini_fixture() {
		let fixture = include_str!("../fixtures/ifacialmocap-udp-mini.txt");
		let mut frame_count = 0;
		for (index, packet) in fixture.lines().enumerate() {
			let input = parse_ifacialmocap_frame(packet, "ifm:fixture", index as u64).expect("fixture packet");
			let frame = input.to_unmotion_frame(index as u64);

			assert_eq!(input.expressions.len(), 52);
			assert!(input.expressions.iter().any(|(name, _)| name == "jawOpen"));
			assert!(input.expressions.iter().any(|(name, _)| name == "eyeBlinkLeft"));
			assert!(frame.signals.iter().any(|signal| signal.name == "face.JawOpen"));
			let face = frame.face.as_ref().expect("face");
			assert_eq!(face.expressions.len(), 52);
			assert!(face.expressions.iter().any(|expression| expression.name == "CheekPuff"));
			assert!(face.expressions.iter().any(|expression| expression.name == "MouthPucker"));
			assert!(face.expressions.iter().any(|expression| expression.name == "MouthClose"));
			assert!(face.expressions.iter().any(|expression| expression.name == "MouthFunnel"));
			assert_eq!(
				frame.body.as_ref().expect("body").humanoid.as_ref().expect("humanoid").bones.len(),
				3
			);
			frame_count += 1;
		}
		assert_eq!(frame_count, 3);
	}

	#[test]
	fn udp_receiver_continues_after_broken_frame() {
		let mut source = IfacialMocapInputSource::bind(IfacialMocapInputConfig {
			source_id: "ifm:udp".to_string(),
			bind_addr: "127.0.0.1:0".parse().expect("addr"),
			remote_addr: None,
			transport: IfacialMocapTransport::Udp,
			start_command: None,
		})
		.expect("bind udp");
		let target = source.local_addr().expect("local addr");
		let sender = UdpSocket::bind("127.0.0.1:0").expect("sender");

		sender.send_to(b"broken", target).expect("send broken");
		sender
			.send_to(
				b"head#6.0,-2.0,0.3|leftEye#3.0,-1.1,0.0|rightEye#3.4,-1.3,0.0|confidence#0.85",
				target,
			)
			.expect("send valid");
		thread::sleep(Duration::from_millis(20));

		let batch = source.poll_batch().expect("poll");

		assert_eq!(batch.frames.len(), 1);
		assert_eq!(batch.decode_errors, 1);
		assert_eq!(batch.frames[0].head.pitch, 6.0);
		assert_eq!(batch.frames[0].head.yaw, -2.0);
	}

	#[test]
	fn udp_receiver_bounds_work_per_poll() {
		let mut source = IfacialMocapInputSource::bind(IfacialMocapInputConfig {
			source_id: "ifm:udp".to_string(),
			bind_addr: "127.0.0.1:0".parse().expect("addr"),
			remote_addr: None,
			transport: IfacialMocapTransport::Udp,
			start_command: None,
		})
		.expect("bind udp");
		let target = source.local_addr().expect("local addr");
		let sender = UdpSocket::bind("127.0.0.1:0").expect("sender");
		let packet = b"head#0,0,0|leftEye#0,0,0|rightEye#0,0,0";
		for _ in 0..(MAX_RECEIVES_PER_POLL + 1) {
			sender.send_to(packet, target).expect("send frame");
		}
		thread::sleep(Duration::from_millis(20));

		let first = source.poll_batch().expect("first poll");
		let second = source.poll_batch().expect("second poll");

		assert_eq!(first.frames.len(), MAX_RECEIVES_PER_POLL);
		assert_eq!(second.frames.len(), 1);
	}

	#[test]
	fn tcp_receiver_reassembles_split_frames() {
		let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
		let remote_addr = listener.local_addr().expect("listener addr");
		let writer = thread::spawn(move || {
			let (mut stream, _) = listener.accept().expect("accept");
			stream.write_all(b"head#3.0,-1.5,0.2|leftEye#1.0,-0.6,0.0|").expect("write 1");
			thread::sleep(Duration::from_millis(10));
			stream
				.write_all(b"rightEye#1.4,-0.8,0.0|confidence#0.9___iFacialMocap")
				.expect("write 2");
		});
		let mut source = IfacialMocapInputSource::bind(IfacialMocapInputConfig::tcp(remote_addr)).expect("connect tcp");

		let mut frames = Vec::new();
		for _ in 0..20 {
			let batch = source.poll_batch().expect("poll");
			frames.extend(batch.frames);
			if !frames.is_empty() {
				break;
			}
			thread::sleep(Duration::from_millis(10));
		}
		writer.join().expect("writer");

		assert_eq!(frames.len(), 1);
		assert_eq!(frames[0].head.pitch, 3.0);
		assert_eq!(frames[0].head.yaw, -1.5);
		assert_eq!(frames[0].confidence, 0.9);
	}

	#[test]
	fn tcp_receiver_reports_peer_close_once() {
		let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
		let remote_addr = listener.local_addr().expect("listener addr");
		let writer = thread::spawn(move || drop(listener.accept().expect("accept")));
		let mut source = IfacialMocapInputSource::bind(IfacialMocapInputConfig::tcp(remote_addr)).expect("connect tcp");
		writer.join().expect("writer");

		let mut closed = None;
		for _ in 0..20 {
			let batch = source.poll_batch().expect("poll close");
			if batch.decode_errors != 0 {
				closed = Some(batch);
				break;
			}
			thread::sleep(Duration::from_millis(10));
		}

		let closed = closed.expect("peer close must be observed");
		assert_eq!(closed.decode_errors, 1);
		assert_eq!(closed.decode_error_examples, vec!["TCP stream closed by peer"]);
		assert_eq!(source.poll_batch().expect("poll after close").decode_errors, 0);
		assert!(source.local_addr().is_err());
	}

	#[test]
	fn tcp_receiver_reconnects_after_peer_close() {
		let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
		let remote_addr = listener.local_addr().expect("listener addr");
		let writer = thread::spawn(move || {
			drop(listener.accept().expect("first accept"));
			let (mut stream, _) = listener.accept().expect("second accept");
			stream
				.write_all(b"head#4,2,1|leftEye#0,0,0|rightEye#0,0,0___iFacialMocap")
				.expect("write reconnected frame");
		});
		let mut source = IfacialMocapInputSource::bind(IfacialMocapInputConfig::tcp(remote_addr)).expect("connect tcp");

		let mut closed = false;
		for _ in 0..20 {
			if source.poll_batch().expect("poll close").decode_errors != 0 {
				closed = true;
				break;
			}
			thread::sleep(Duration::from_millis(10));
		}
		assert!(closed, "first peer close must be observed");
		source.tcp_reconnect_after = Some(Instant::now());
		let mut frames = Vec::new();
		for _ in 0..20 {
			frames.extend(source.poll_batch().expect("poll reconnect").frames);
			if !frames.is_empty() {
				break;
			}
			thread::sleep(Duration::from_millis(10));
		}
		writer.join().expect("writer");

		assert_eq!(frames.len(), 1);
		assert_eq!(frames[0].head.pitch, 4.0);
	}
}
