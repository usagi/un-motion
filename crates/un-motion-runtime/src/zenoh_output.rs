//! Zenoh による UNMotionFrame 出力 worker。
//!
//! UNMotion から外部 (UN Avatar / UNVirtualAvatarConnect / 任意の Zenoh subscriber) へ
//! `UNMotionFrame` を publish する。
//!
//! - 設計は VMC output worker と同じスレッドモデル: `spawn_zenoh_output_worker` で
//!   バックグラウンドスレッドを起動し、`Sender<ZenohOutputCommand>` で
//!   post-process 済み `UNMotionFrame` を送り込む。
//! - Publisher backend は `un-motion-frame-zenoh::ZenohSessionBackend` を実セッションとして使う。
//!   `[features = ["zenoh-transport"]]` (default-on) を前提とする。

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::{
	Arc,
	atomic::{AtomicBool, AtomicU64, Ordering},
	mpsc::{self, Receiver, Sender, SyncSender, TrySendError},
};
use std::thread::{self, JoinHandle};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::Context;
use tracing::{debug, info, warn};
use un_motion_frame::{
	CoordinateSpace, Handedness, HumanoidBone, LengthUnit, MotionSourceInfo, MotionSourceKind, MouthMotion, MouthOrigin, MouthState,
	TimestampBasis, TrackingState, UNMotionFrame,
};
use un_motion_frame_zenoh::lan::{Code, Pass, free_address, listen_at};
use un_motion_frame_zenoh::local::{self, Lan, Place, Role};
use un_motion_frame_zenoh::{Publisher, TopicMode, ZenohSessionBackend, ZenohSessionConfig, ZenohTopicStrategy};
use un_link_session::Wait as _;

use crate::OutputDisconnected;
use crate::modifier::{ModifierConfig, ModifierPipeline};
use crate::output::LatestFrameSlot;
use crate::signal_enrich::enrich_frame_with_signal_derived_motion;

/// 同じ合言葉を持つ別の PC を待つ。
#[derive(Clone, Debug, PartialEq)]
pub struct LanOutput {
	/// まだ決まっていなければ `None`。その間は待たない。
	pub code: Option<Code>,
	/// 探した人の画面に出る、この PC の名前。
	pub name: String,
	/// 待つ口。`0.0.0.0` ならどの口でも待つ。この PC の中だけの住所なら、LAN へは何も出さない。
	pub ip: IpAddr,
}

/// UNMotion → Zenoh 出力の設定。
#[derive(Clone, Debug, PartialEq)]
pub struct ZenohOutputConfig {
	/// `un-motion/frame` のような末尾 `/` を含まないベース key。
	/// `ZenohTopicStrategy::base_key_expr` にそのまま渡される。
	pub base_key_expr: String,
	/// publish 時の key 構築モード (`Frame` / `ByPrimarySource` / `ByStreamId`)。
	pub topic_mode: TopicMode,
	/// `UNMotionFrame.header.stream_id` に詰める論理ストリーム識別子。
	/// `None` のときは `MotionHeader` の既定 (= 未設定) のまま。
	/// `TopicMode::ByStreamId` を使うときは設定しておくと subscriber 側で区別しやすい。
	pub stream_id: Option<String>,
	/// 1 フレームあたりの公称インターバル (nanoseconds)。
	/// `UNMotionFrame.header.expected_dt_ns` に詰める。`None` なら未設定。
	pub expected_dt_ns: Option<u64>,
	/// publisher の `producer` フィールドに詰める識別子。`None` なら未設定。
	pub producer: Option<String>,
	/// 版1 だけを読める相手へも送る。
	pub v1: bool,
	/// 同じ PC の中で落ち合う場。
	pub place: Place,
	/// 別の PC も待つ時だけ。
	pub lan: Option<LanOutput>,
	/// 合言葉も暗号化も無い口。版1 や外のアプリのために、明示した時だけ開く。
	pub listen_endpoint: Option<String>,
	/// Capturer 出力段の Modifier 設定 (Engine 非依存の bone subset filter)。
	/// 既定 (`ModifierConfig::default()`) は pass-through (全カテゴリ ON) なので、
	/// 既存の Capturer は何も変更せずに従来通り動作する。
	pub modifier: ModifierConfig,
	pub microphone: un_motion_microphone::Config,
}

impl ZenohOutputConfig {
	pub fn new(base_key_expr: impl Into<String>) -> Self {
		Self {
			base_key_expr: base_key_expr.into(),
			topic_mode: TopicMode::Frame,
			stream_id: None,
			expected_dt_ns: None,
			producer: None,
			v1: false,
			place: Place::shared(),
			lan: None,
			listen_endpoint: None,
			modifier: ModifierConfig::default(),
			microphone: Default::default(),
		}
	}

	pub fn with_topic_mode(mut self, mode: TopicMode) -> Self {
		self.topic_mode = mode;
		self
	}

	pub fn with_stream_id(mut self, stream_id: impl Into<String>) -> Self {
		self.stream_id = Some(stream_id.into());
		self
	}

	pub fn with_expected_dt_ns(mut self, expected_dt_ns: u64) -> Self {
		self.expected_dt_ns = Some(expected_dt_ns);
		self
	}

	pub fn with_producer(mut self, producer: impl Into<String>) -> Self {
		self.producer = Some(producer.into());
		self
	}

	pub fn with_listen_endpoint(mut self, endpoint: impl Into<String>) -> Self {
		self.listen_endpoint = Some(endpoint.into());
		self
	}

	pub fn with_modifier(mut self, modifier: ModifierConfig) -> Self {
		self.modifier = modifier;
		self
	}

	pub fn topic_strategy(&self) -> ZenohTopicStrategy {
		ZenohTopicStrategy::new(self.base_key_expr.clone(), self.topic_mode)
	}
}

#[derive(Clone, Debug, PartialEq)]
pub enum ZenohOutputFrame {
	UnmotionFrame(Box<UNMotionFrame>),
	SharedUnmotionFrame(Arc<UNMotionFrame>),
}

impl From<UNMotionFrame> for ZenohOutputFrame {
	fn from(frame: UNMotionFrame) -> Self {
		Self::UnmotionFrame(Box::new(frame))
	}
}

impl From<Arc<UNMotionFrame>> for ZenohOutputFrame {
	fn from(frame: Arc<UNMotionFrame>) -> Self {
		Self::SharedUnmotionFrame(frame)
	}
}

#[derive(Clone, Debug, PartialEq)]
pub enum ZenohOutputCommand {
	FrameReady,
	Shutdown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ZenohOutputStats {
	pub sent_frames: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ZenohOutputEvent {
	Sent {
		key_expr: String,
		frames: u64,
	},
	Error {
		message: String,
	},
	Stopped {
		stats: ZenohOutputStats,
	},
	/// 別の PC がつなぐ住所が決まったか、変わった。
	Lan(LanState),
}

/// 別の PC を待てているか。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LanState {
	/// 別の PC がつなぐ住所。ネットワークにつながっていなければ `None`。
	pub address: Option<String>,
	pub error: Option<String>,
}

/// 開いたつながりと、別の PC を待つ口。
struct Link {
	backend: ZenohSessionBackend,
	/// 待つ合言葉。`None` なら待っていない。
	pass: Option<Pass>,
	port: Option<SocketAddr>,
	error: Option<String>,
}

impl Link {
	/// `before` は、前に待っていた番号。相手の PC は番号でつなぐので、空いていれば同じ物を使う。
	fn open(config: &ZenohOutputConfig, before: Option<SocketAddr>) -> anyhow::Result<Self> {
		let mut link = None;
		let mut error = None;
		let mut pass = None;
		if let Some(lan) = &config.lan {
			match lan.code.as_ref().map(Pass::new) {
				Some(Ok(made)) => {
					(link, error) = Self::listen(config, lan, &made, before);
					pass = Some(made);
				}
				Some(Err(e)) => error = Some(e.to_string()),
				None => error = Some("no code has been set".into()),
			}
		}
		if let Some(error) = &error {
			warn!(target: "un_motion_runtime::zenoh_output", %error, "other PCs cannot connect; sending within this PC only");
		}
		let (backend, port) = match link {
			Some((backend, port)) => (backend, Some(port)),
			// 別の PC を待てなくても、同じ PC の中へは送る。
			None => (Self::join(config, None)?, None),
		};
		Ok(Self {
			backend,
			pass,
			port,
			error,
		})
	}

	fn listen(
		config: &ZenohOutputConfig,
		lan: &LanOutput,
		pass: &Pass,
		before: Option<SocketAddr>,
	) -> (Option<(ZenohSessionBackend, SocketAddr)>, Option<String>) {
		let mut error = None;
		// 空いた番号を見てから開くまでに、ほかのアプリに取られる事がある。
		for _ in 0..3 {
			let Some(port) = before.filter(is_free).or_else(|| free_address(lan.ip)) else {
				return (None, Some("every port for other PCs is taken".into()));
			};
			let lan = Lan {
				pass: Some(pass.clone()),
				listen: vec![listen_at(port, &lan.name)],
				announce: !lan.ip.is_loopback(),
				..Lan::default()
			};
			match Self::join(config, Some(lan)) {
				Ok(backend) => return (Some((backend, port)), None),
				Err(e) => error = Some(format!("{e:#}")),
			}
		}
		(None, error)
	}

	fn join(config: &ZenohOutputConfig, lan: Option<Lan>) -> anyhow::Result<ZenohSessionBackend> {
		// 検査どうしが、ほかと混ざらずにつながるための形。
		if let (Some(endpoint), None) = (&config.listen_endpoint, &lan)
			&& endpoint.starts_with("tcp/127.0.0.1:")
		{
			let session = ZenohSessionConfig::default()
				.with_listen_endpoint(endpoint.clone())
				.with_multicast_scouting(false);
			return ZenohSessionBackend::open(&session).context("Zenoh session open");
		}
		let lan = match (&config.listen_endpoint, lan) {
			(None, lan) => lan,
			(Some(plain), lan) => {
				let mut lan = lan.unwrap_or_default();
				lan.listen.push(plain.clone());
				Some(lan)
			}
		};
		let opened = local::open_in(&config.place, &[], Role::Sender, lan.as_ref()).context("Zenoh session open")?;
		match (opened.seat, &opened.refused) {
			(Some(seat), _) => info!(target: "un_motion_runtime::zenoh_output", seat, "took a seat among the apps on this PC"),
			(None, reason) => {
				warn!(target: "un_motion_runtime::zenoh_output", ?reason, "no free seat; only apps with a seat can connect")
			}
		}
		Ok(ZenohSessionBackend::from_session(opened.session))
	}
}

impl Drop for ZenohOutputWorker {
	fn drop(&mut self) {
		self.leave();
	}
}

fn is_free(port: &SocketAddr) -> bool {
	UdpSocket::bind(port).is_ok()
}

/// 別の PC から見た、この PC の住所。荷物は送らず、OS にどの口を使うかだけを尋ねる。
fn seen_from_outside(port: SocketAddr) -> Option<SocketAddr> {
	if !port.ip().is_unspecified() {
		return Some(port);
	}
	let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
	probe.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
	let ip = probe.local_addr().ok()?.ip();
	(!ip.is_unspecified() && !ip.is_loopback()).then(|| SocketAddr::new(ip, port.port()))
}

/// 声の口は、「表情」を切っていても足す。表情はほかの元に任せ、口だけを声で動かす使い方がある。
fn apply_modifier_and_voice(modifier: &mut ModifierPipeline, frame: &mut UNMotionFrame, mouth: Option<un_motion_lipsync::Mouth>) {
	modifier.apply(frame);
	if let Some(mouth) = mouth {
		frame.mouth = Some(voice_mouth(mouth));
	}
}

/// 送る直前と同じ加工。記録に使う。`output` があれば、声の口も足す。
pub fn as_sent(modifier: &ModifierConfig, output: Option<&ZenohOutputWorkerHandle>) -> crate::record_tap::AsSent {
	let mut pipeline = ModifierPipeline::from_config(modifier);
	let voice = output.map(|output| Arc::clone(&output.voice));
	Box::new(move |frame| {
		enrich_frame_with_signal_derived_motion(frame);
		apply_modifier_and_voice(&mut pipeline, frame, voice.as_ref().and_then(fresh));
	})
}

/// 今も声が届いている時の口。
fn fresh(voice: &Voice) -> Option<un_motion_lipsync::Mouth> {
	let (at, mouth) = (*voice.lock().ok()?)?;
	(at.elapsed() < std::time::Duration::from_millis(500)).then_some(mouth)
}

pub(crate) fn voice_mouth(mouth: un_motion_lipsync::Mouth) -> MouthMotion {
	let open = mouth.vowels.iter().chain([&mouth.closure]).any(|v| *v > 0.);
	MouthMotion {
		origin: MouthOrigin::Voice,
		state: if open { MouthState::Active } else { MouthState::Silent },
		vowels: mouth.vowels,
		closed: mouth.closure,
		age_ns: None,
	}
}

pub struct ZenohOutputWorker {
	local: Option<(unm_link::Capturer,un_motion_frame_link::host::Worker)>,
	config: ZenohOutputConfig,
	modifier_pipeline: ModifierPipeline,
	/// 開き直す間だけ `None`。
	publisher: Option<Publisher<ZenohSessionBackend>>,
	pass: Option<Pass>,
	port: Option<SocketAddr>,
	lan: LanState,
	next_sequence: u64,
	last_direct_frame_timestamp_ns: Option<u64>,
	stats: ZenohOutputStats,
	max_publish_us: u64,
}

impl ZenohOutputWorker {
	pub fn open(config: ZenohOutputConfig) -> anyhow::Result<Self> {
		info!(
			target: "un_motion_runtime::zenoh_output",
			base_key_expr = %config.base_key_expr,
			topic_mode = ?config.topic_mode,
			stream_id = ?config.stream_id,
			producer = ?config.producer,
			listen_endpoint = ?config.listen_endpoint,
			"opening Zenoh session for UNMotionFrame publisher (default features = zenoh-transport)",
		);
		if let Some(route)=un_motion_frame_link::host::Local::configured(&config.base_key_expr)? {
			anyhow::ensure!(route.subject.is_none() && !config.v1 && config.lan.is_none() && config.listen_endpoint.is_none() && config.topic_mode==TopicMode::Frame,"UNLink requires an owner-only local frame route");
			let mut routes=un_motion_frame_link::link::Routes::default();
			let source=unm_link::Capturer::new(format!("unm-{}",std::process::id()),config.stream_id.clone())?;
			source.expose(&mut routes,config.base_key_expr.trim_end_matches('/'))?;
			let mut worker=Self::empty(config);
			worker.local=Some((source,route.serve(routes)?));
			return Ok(worker)
		}
		let link = Link::open(&config, None)?;
		info!(
			target: "un_motion_runtime::zenoh_output",
			base_key_expr = %config.base_key_expr,
			"Zenoh session ready; subscribers should match this base key (UN Avatar default: 'un-motion/frame/v2')",
		);
		Ok(Self::with_link(config, link))
	}

	pub fn with_backend(config: ZenohOutputConfig, backend: ZenohSessionBackend) -> Self {
		let link = Link {
			backend,
			pass: None,
			port: None,
			error: None,
		};
		Self::with_link(config, link)
	}

	fn with_link(config: ZenohOutputConfig, link: Link) -> Self {
		let mut worker=Self::empty(config);
		worker.take(link);
		worker
	}

	fn empty(config: ZenohOutputConfig)->Self {
		Self {
			local: None,
			modifier_pipeline: ModifierPipeline::from_config(&config.modifier),
			config,
			publisher: None,
			pass: None,
			port: None,
			lan: LanState::default(),
			next_sequence: 0,
			last_direct_frame_timestamp_ns: None,
			stats: ZenohOutputStats::default(),
			max_publish_us: 0,
		}
	}

	fn take(&mut self, link: Link) {
		let publisher = Publisher::new(link.backend)
			.with_strategy(self.config.topic_strategy())
			.with_v1(self.config.v1);
		(self.publisher, self.pass, self.port) = (Some(publisher), link.pass, link.port);
		self.lan = LanState {
			address: self.port.and_then(seen_from_outside).map(|a| a.to_string()),
			error: link.error,
		};
	}

	/// PC の住所が変わっていたら、新しい住所で待ち直す。別の PC に見せる物が変わったら返す。
	fn follow_address(&mut self) -> anyhow::Result<Option<LanState>> {
		let Some(pass) = &self.pass else { return Ok(None) };
		let before = self.lan.clone();
		if self.publisher.is_none() || pass.is_stale().unwrap_or(false) {
			info!(target: "un_motion_runtime::zenoh_output", "the address of this PC changed; opening again for other PCs");
			self.reopen()?;
		} else {
			self.lan.address = self.port.and_then(seen_from_outside).map(|a| a.to_string());
		}
		Ok((self.lan != before).then(|| self.lan.clone()))
	}

	fn reopen(&mut self) -> anyhow::Result<()> {
		let before = self.port;
		self.leave();
		let link = Link::open(&self.config, before)?;
		self.take(link);
		Ok(())
	}

	/// 席と番号を空ける。すぐ後で開く人が同じ物を取れるよう、空くまで待つ。
	fn leave(&mut self) {
		let Some(publisher) = self.publisher.take() else { return };
		if let Err(error) = publisher.into_backend().session().close().wait() {
			warn!(target: "un_motion_runtime::zenoh_output", %error, "the connection did not close cleanly");
		}
		if let Some(port) = self.port.take() {
			let start = Instant::now();
			while !is_free(&port) && start.elapsed().as_secs() < 1 {
				thread::sleep(std::time::Duration::from_millis(5));
			}
		}
	}

	pub fn stats(&self) -> &ZenohOutputStats {
		&self.stats
	}

	pub fn config(&self) -> &ZenohOutputConfig {
		&self.config
	}

	pub fn send_frame(&mut self, frame: ZenohOutputFrame) -> anyhow::Result<ZenohOutputEvent> {
		self.send_with_mouth(frame, None)
	}

	fn send_with_mouth(&mut self, frame: ZenohOutputFrame, mouth: Option<un_motion_lipsync::Mouth>) -> anyhow::Result<ZenohOutputEvent> {
		let mut unmotion_frame = match frame {
			ZenohOutputFrame::UnmotionFrame(frame) => self.finalize_frame(*frame),
			ZenohOutputFrame::SharedUnmotionFrame(frame) => self.finalize_frame((*frame).clone()),
		};
		// MediaPipe Native などの signal-only frame は VMC 出力側では signal fallback で
		// Humanoid bone OSC に変換される。UNMF/Z でも同じ意味の body/face を載せてから
		// publish しないと、UNAvatar 側が直接適用できない。
		enrich_frame_with_signal_derived_motion(&mut unmotion_frame);
		// Engine 非依存の Modifier を出力直前に適用。
		// `is_pass_through()` の場合は内部で早期 return するので overhead は無い。
		apply_modifier_and_voice(&mut self.modifier_pipeline, &mut unmotion_frame, mouth);
		self.next_sequence = self.next_sequence.saturating_add(1);
		if let Some((source,_))=&mut self.local {
			source.send_capture(unmotion_frame)?;
			self.stats.sent_frames+=1;
			return Ok(ZenohOutputEvent::Sent{key_expr:self.config.base_key_expr.clone(),frames:1})
		}
		let publisher = self.publisher.as_mut().context("the connection is being opened again")?;
		let key_expr = publisher.strategy().key_expr_for_frame(&unmotion_frame);
		let publish_started = Instant::now();
		let publish_result = publisher.send(&unmotion_frame);
		let publish_us = publish_started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
		self.max_publish_us = self.max_publish_us.max(publish_us);
		publish_result.map_err(|e| anyhow::anyhow!("zenoh publish failed on {key_expr}: {e}"))?;
		self.stats.sent_frames = self.stats.sent_frames.saturating_add(1);
		// 初回 1 frame と以降は 600 frame ごとに INFO で「実際に publish した key と
		// payload 概要」を出す。これにより subscribe 側 (UN Avatar) で同じ key を
		// listen しているか / 中身は空でないか をユーザー stderr で確認できる。
		if self.stats.sent_frames == 1 || self.stats.sent_frames.is_multiple_of(600) {
			let bones = unmotion_frame
				.body
				.as_ref()
				.and_then(|b| b.humanoid.as_ref())
				.map(|h| h.bones.len())
				.unwrap_or(0);
			let blendshapes = unmotion_frame.face.as_ref().map(|f| f.expressions.len()).unwrap_or(0);
			let left_hand_fingers = unmotion_frame.left_hand.as_ref().map(|h| h.fingers.len()).unwrap_or(0);
			let right_hand_fingers = unmotion_frame.right_hand.as_ref().map(|h| h.fingers.len()).unwrap_or(0);
			let left_hand_joints = unmotion_frame
				.left_hand
				.as_ref()
				.map(|h| h.fingers.iter().map(|f| f.joints.len()).sum::<usize>())
				.unwrap_or(0);
			let right_hand_joints = unmotion_frame
				.right_hand
				.as_ref()
				.map(|h| h.fingers.iter().map(|f| f.joints.len()).sum::<usize>())
				.unwrap_or(0);
			let left_finger_probe = diagnostic_finger_quat_summary(unmotion_frame.left_hand.as_ref());
			let right_finger_probe = diagnostic_finger_quat_summary(unmotion_frame.right_hand.as_ref());
			info!(
				target: "un_motion_runtime::zenoh_output",
				sent_frames = self.stats.sent_frames,
				key_expr = %key_expr,
				sequence = unmotion_frame.header.sequence,
				bones,
				blendshapes,
				left_hand_fingers,
				right_hand_fingers,
				left_hand_joints,
				right_hand_joints,
				left_finger_probe = %left_finger_probe,
				right_finger_probe = %right_finger_probe,
				coordinate_space = ?unmotion_frame.header.coordinate_space,
				"UNMotionFrame/Zenoh publish (subscribers should listen on the same key)",
			);
		}
		Ok(ZenohOutputEvent::Sent { key_expr, frames: 1 })
	}

	pub fn stopped_event(&self) -> ZenohOutputEvent {
		ZenohOutputEvent::Stopped { stats: self.stats.clone() }
	}

	/// 既に組み立てられた UNMotionFrame に対して、worker 設定 (stream_id / expected_dt_ns /
	/// sequence) を後付けで適用し、subscriber が期待する header 既定値を補完する。
	///
	/// # Phase E retrograde fix (E-α-3/4/5 で発生した受信不具合の修正)
	///
	/// UNMotionFrame 単一ルート化後、Engine 側が `coordinate_space` / `timestamp_basis` /
	/// `sources` 等の header フィールドを未設定 (= `Default::default() == Unknown`) のまま
	/// publish するケースがあった。UN Avatar の retarget は `frame.header.coordinate_space`
	/// を見て VRM 座標への変換を行うので、これが `Unknown` だと bone rotation が
	/// 意味不明になり、結果として「subscriber は受信しているがアバターが動かない」
	/// 沈黙故障になっていた。
	///
	/// ここでは subscriber が必要とする header の暗黙既定値を publish 直前に保証する。
	/// 値が既に明示設定されている (Engine 側で適切に埋めている) 場合は触らない方針
	/// (`Unknown` のときだけ補完)。
	fn finalize_frame(&mut self, mut frame: UNMotionFrame) -> UNMotionFrame {
		frame.header.sequence = self.next_sequence;
		note_ages(&mut frame);
		if let Some(stream_id) = &self.config.stream_id {
			frame.header.stream_id = Some(stream_id.clone());
		}
		if let Some(expected_dt_ns) = self
			.observed_direct_expected_dt_ns(frame.header.frame_timestamp_ns)
			.or(self.config.expected_dt_ns)
			.or(frame.header.expected_dt_ns)
		{
			frame.header.expected_dt_ns = Some(expected_dt_ns);
		}
		if let Some(producer) = &self.config.producer
			&& frame.metadata.producer.is_none()
		{
			frame.metadata.producer = Some(producer.clone());
		}
		// Phase E retrograde fix: coordinate_space / timestamp_basis の補完。
		// MediaPipe Native source は UNMotionFrame::new() の default 値 (= Unknown) のまま
		// 出してくるため、UN Avatar 側の retarget が機能しなくなっていた。
		if frame.header.coordinate_space == CoordinateSpace::Unknown {
			frame.header.coordinate_space = CoordinateSpace::UNMotion;
		}
		if frame.header.handedness == Handedness::Unknown && frame.header.coordinate_space == CoordinateSpace::UNMotion {
			frame.header.handedness = Handedness::LeftHanded;
		}
		if frame.header.timestamp_basis == TimestampBasis::Unknown {
			frame.header.timestamp_basis = TimestampBasis::UnixEpoch;
		}
		if frame.header.length_unit == LengthUnit::default() {
			frame.header.length_unit = LengthUnit::Meter;
		}
		// sources が空ならフォールバック: subscriber が `sources.first().source_id` で
		// primary を識別する実装に備える。`stream_id` が事実上の Capturer 識別子。
		if frame.sources.is_empty()
			&& let Some(stream_id) = &self.config.stream_id
		{
			frame.sources.push(MotionSourceInfo {
				source_id: stream_id.clone(),
				source_kind: MotionSourceKind::WebcamPose,
				display_name: self.config.producer.clone(),
				confidence: 1.0,
				latency_ns: None,
				state: TrackingState::Valid,
			});
		}
		// capture / frame / processed timestamp が未設定 (= 0) なら現在時刻で埋める。
		// Engine 側で適切な時刻が入っているなら触らない。未設定 frame でも
		// subscriber 側の latency 計測等が想定通り動くようにする。
		let now_ns = SystemTime::now()
			.duration_since(UNIX_EPOCH)
			.map(|d| d.as_nanos() as u64)
			.unwrap_or_default();
		if frame.header.capture_timestamp_ns == 0 {
			frame.header.capture_timestamp_ns = now_ns;
		}
		if frame.header.frame_timestamp_ns == 0 {
			frame.header.frame_timestamp_ns = now_ns;
		}
		if frame.header.processed_timestamp_ns == 0 {
			frame.header.processed_timestamp_ns = now_ns;
		}
		frame
	}

	fn observed_direct_expected_dt_ns(&mut self, frame_timestamp_ns: u64) -> Option<u64> {
		observe_frame_dt_ns(&mut self.last_direct_frame_timestamp_ns, frame_timestamp_ns)
	}
}

/// 撮ってから送るまでの時間。部位の `age_ns` は、撮った時から数えた値で届くので、ここで足す。
fn note_ages(frame: &mut UNMotionFrame) {
	const FAR: u64 = 60_000_000_000;
	let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
	let captured = frame.header.capture_timestamp_ns;
	// 別の時計で書かれた時刻は使わない。
	frame.sent_age_ns = now.checked_sub(captured).filter(|age| *age < FAR);
	let parts = &mut frame.parts;
	for part in [
		&mut parts.body,
		&mut parts.face,
		&mut parts.eyes,
		&mut parts.left_hand,
		&mut parts.right_hand,
	] {
		part.age_ns = part.age_ns.and_then(|age| Some(age + frame.sent_age_ns?));
	}
}

fn observe_frame_dt_ns(last_frame_timestamp_ns: &mut Option<u64>, frame_timestamp_ns: u64) -> Option<u64> {
	if frame_timestamp_ns == 0 {
		return None;
	}
	let observed = last_frame_timestamp_ns
		.and_then(|previous| frame_timestamp_ns.checked_sub(previous))
		.filter(|dt| *dt > 0);
	*last_frame_timestamp_ns = Some(frame_timestamp_ns);
	observed
}

fn diagnostic_finger_quat_summary(hand: Option<&un_motion_frame::HandMotion>) -> String {
	let Some(hand) = hand else {
		return "none".to_string();
	};
	hand.fingers
		.iter()
		.filter_map(|finger| {
			let quat = finger.joints.first()?.rotation?;
			Some(format!(
				"{:?}=({:.3},{:.3},{:.3},{:.3})",
				finger.finger, quat.x, quat.y, quat.z, quat.w
			))
		})
		.collect::<Vec<_>>()
		.join(";")
}

/// 最後に声から作った口と、その時刻。
type Voice = Arc<std::sync::Mutex<Option<(std::time::Instant, un_motion_lipsync::Mouth)>>>;

pub struct ZenohOutputWorkerHandle {
	pub base_key_expr: String,
	command_tx: SyncSender<ZenohOutputCommand>,
	latest_frame: LatestFrameSlot<ZenohOutputFrame>,
	replaced_frames: Arc<AtomicU64>,
	voice: Voice,
	join: Option<JoinHandle<()>>,
	stop: Arc<AtomicBool>,
}

impl ZenohOutputWorkerHandle {
	pub fn send(&self, frame: impl Into<ZenohOutputFrame>) -> Result<bool, OutputDisconnected> {
		if self.latest_frame.replace_with_status(frame.into())? {
			self.replaced_frames.fetch_add(1, Ordering::Relaxed);
		}
		match self.command_tx.try_send(ZenohOutputCommand::FrameReady) {
			Ok(()) | Err(TrySendError::Full(_)) => Ok(true),
			Err(TrySendError::Disconnected(_)) => Err(OutputDisconnected),
		}
	}

	/// 声で動かしている口の開き。マイクから声が届いていなければ `None`。黙っている時は 0。
	pub fn voice(&self) -> Option<f32> {
		let [a, i, u, e, o] = fresh(&self.voice)?.vowels;
		Some(a.max(o).max(i.max(u).max(e) * 0.5).clamp(0., 1.))
	}

	pub fn shutdown(&self) {
		self.stop.store(true, Ordering::Release);
		let _ = self.command_tx.try_send(ZenohOutputCommand::Shutdown);
	}

	pub fn join(mut self) -> thread::Result<()> {
		self.shutdown();
		if let Some(join) = self.join.take() { join.join() } else { Ok(()) }
	}
}

pub fn spawn_zenoh_output_worker(config: ZenohOutputConfig, event_tx: Sender<ZenohOutputEvent>) -> anyhow::Result<ZenohOutputWorkerHandle> {
	let worker = ZenohOutputWorker::open(config)?;
	let base_key_expr = worker.config.base_key_expr.clone();
	let topic_mode = worker.config.topic_mode;
	let stream_id = worker.config.stream_id.clone();
	let latest_frame = LatestFrameSlot::new();
	let worker_latest_frame = latest_frame.clone();
	let replaced_frames = Arc::new(AtomicU64::new(0));
	let worker_replaced_frames = Arc::clone(&replaced_frames);
	info!(
		target: "un_motion_runtime::zenoh_output",
		base_key_expr = %base_key_expr,
		?topic_mode,
		stream_id = stream_id.as_deref().unwrap_or("-"),
		"Zenoh output worker started",
	);
	let (command_tx, command_rx) = mpsc::sync_channel(1);
	let stop = Arc::new(AtomicBool::new(false));
	let worker_stop = Arc::clone(&stop);
	let voice = Voice::default();
	let worker_voice = Arc::clone(&voice);
	let join = thread::spawn(move || {
		run_zenoh_output_worker(
			worker,
			command_rx,
			worker_latest_frame,
			event_tx,
			worker_stop,
			worker_replaced_frames,
			worker_voice,
		)
	});
	Ok(ZenohOutputWorkerHandle {
		base_key_expr,
		command_tx,
		latest_frame,
		replaced_frames,
		voice,
		join: Some(join),
		stop,
	})
}

/// PC の住所が変わったかを見る間隔。
const LOOK_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

fn run_zenoh_output_worker(
	mut worker: ZenohOutputWorker,
	command_rx: Receiver<ZenohOutputCommand>,
	latest_frame: LatestFrameSlot<ZenohOutputFrame>,
	event_tx: Sender<ZenohOutputEvent>,
	stop: Arc<AtomicBool>,
	replaced_frames: Arc<AtomicU64>,
	voice: Voice,
) {
	// 1 秒に 1 回程度の頻度で送信状況を debug ログに出す。多すぎると log が溢れ、
	// 少なすぎると Phase E e2e Step B の切り分けに使えないので保守的に 30 frame 毎。
	const SEND_LOG_INTERVAL: u64 = 30;
	let base_key_expr = worker.config.base_key_expr.clone();
	// CPAL streams stay on the output thread. The microphone has its own switch.
	let mut mic = un_motion_microphone::Microphone::default();
	mic.configure(Ok(worker.config.microphone.clone()));
	let mut retry_at = None;
	if worker.config.lan.is_some() {
		let _ = event_tx.send(ZenohOutputEvent::Lan(worker.lan.clone()));
	}
	let mut looked = std::time::Instant::now();
	for command in command_rx {
		if stop.load(Ordering::Acquire) {
			break;
		}
		match command {
			ZenohOutputCommand::FrameReady => {
				if looked.elapsed() >= LOOK_EVERY {
					looked = std::time::Instant::now();
					match worker.follow_address() {
						Ok(Some(lan)) => {
							let _ = event_tx.send(ZenohOutputEvent::Lan(lan));
						}
						Ok(None) => {}
						Err(error) => {
							let message = format!("{error:#}");
							warn!(target: "un_motion_runtime::zenoh_output", %message, "could not open again");
							let _ = event_tx.send(ZenohOutputEvent::Error { message });
						}
					}
				}
				let Some(frame) = latest_frame.take() else { continue };
				if retry_at.is_some_and(|t| std::time::Instant::now() >= t) {
					mic.configure(Ok(worker.config.microphone.clone()));
					retry_at = None;
				}
				let pose = mic.read(true);
				if let Ok(mut voice) = voice.lock() {
					*voice = pose.map(|mouth| (std::time::Instant::now(), mouth));
				}
				if retry_at.is_none()
					&& let Some(message) = mic.error()
				{
					warn!(%message, "UNMF/Z microphone unavailable");
					let _ = event_tx.send(ZenohOutputEvent::Error {
						message: format!("Microphone: {message}"),
					});
					retry_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
				}
				match worker.send_with_mouth(frame, pose) {
					Ok(event) => {
						let frames = worker.stats().sent_frames;
						if frames == 1 || frames.is_multiple_of(600) {
							info!(target: "un_motion_runtime::zenoh_output",
								stream_id = worker.config.stream_id.as_deref().unwrap_or("-"),
								sent_frames = frames,
								replaced_frames = replaced_frames.load(Ordering::Relaxed),
								max_publish_us = worker.max_publish_us,
								"UNMF output timing (cumulative; publish is not receiver acknowledgement)");
						}
						if (frames == 1 || frames.is_multiple_of(SEND_LOG_INTERVAL))
							&& let ZenohOutputEvent::Sent { key_expr, .. } = &event
						{
							debug!(
								target: "un_motion_runtime::zenoh_output",
								base_key_expr = %base_key_expr,
								key_expr = %key_expr,
								sent_frames = frames,
								"Zenoh publish ok",
							);
						}
						let _ = event_tx.send(event);
					}
					Err(error) => {
						warn!(
							target: "un_motion_runtime::zenoh_output",
							base_key_expr = %base_key_expr,
							error = %error,
							"Zenoh publish failed",
						);
						let _ = event_tx.send(ZenohOutputEvent::Error {
							message: error.to_string(),
						});
					}
				}
			}
			ZenohOutputCommand::Shutdown => break,
		}
	}
	info!(
		target: "un_motion_runtime::zenoh_output",
		base_key_expr = %base_key_expr,
		sent_frames = worker.stats().sent_frames,
		replaced_frames = replaced_frames.load(Ordering::Relaxed),
		max_publish_us = worker.max_publish_us,
		"Zenoh output worker stopped",
	);
	let _ = event_tx.send(worker.stopped_event());
}

/// VMC / UNMotion ランタイムが扱うボーン名文字列を `HumanoidBone` enum に解決する。
///
/// 既知の VRM Humanoid bone 名のみ拾い、未知の名前 (custom bone, head accessory, etc.) は
/// `None` を返して呼び出し側で捨てさせる。
pub fn vmc_bone_name_to_humanoid_bone(name: &str) -> Option<HumanoidBone> {
	match name {
		"Hips" => Some(HumanoidBone::Hips),
		"Spine" => Some(HumanoidBone::Spine),
		"Chest" => Some(HumanoidBone::Chest),
		"UpperChest" => Some(HumanoidBone::UpperChest),
		"Neck" => Some(HumanoidBone::Neck),
		"Head" => Some(HumanoidBone::Head),
		"LeftShoulder" => Some(HumanoidBone::LeftShoulder),
		"LeftUpperArm" => Some(HumanoidBone::LeftUpperArm),
		"LeftLowerArm" => Some(HumanoidBone::LeftLowerArm),
		"LeftHand" => Some(HumanoidBone::LeftHand),
		"RightShoulder" => Some(HumanoidBone::RightShoulder),
		"RightUpperArm" => Some(HumanoidBone::RightUpperArm),
		"RightLowerArm" => Some(HumanoidBone::RightLowerArm),
		"RightHand" => Some(HumanoidBone::RightHand),
		"LeftUpperLeg" => Some(HumanoidBone::LeftUpperLeg),
		"LeftLowerLeg" => Some(HumanoidBone::LeftLowerLeg),
		"LeftFoot" => Some(HumanoidBone::LeftFoot),
		"LeftToes" => Some(HumanoidBone::LeftToes),
		"RightUpperLeg" => Some(HumanoidBone::RightUpperLeg),
		"RightLowerLeg" => Some(HumanoidBone::RightLowerLeg),
		"RightFoot" => Some(HumanoidBone::RightFoot),
		"RightToes" => Some(HumanoidBone::RightToes),
		"LeftEye" => Some(HumanoidBone::LeftEye),
		"RightEye" => Some(HumanoidBone::RightEye),
		"Jaw" => Some(HumanoidBone::Jaw),
		_ => None,
	}
}

#[cfg(test)]
mod tests {
	#[test]
	#[ignore = "paired loopback with UNA, set UN_MIC_TEST_PORT"]
	fn microphone_loopback_sender() {
		use super::*;
		let port = std::env::var("UN_MIC_TEST_PORT").unwrap().parse::<u16>().unwrap();
		let session = ZenohSessionConfig::default()
			.with_multicast_scouting(false)
			.with_listen_endpoint(format!("tcp/127.0.0.1:{port}"));
		let backend = ZenohSessionBackend::open(&session).unwrap();
		let mut worker = ZenohOutputWorker::with_backend(ZenohOutputConfig::new("un-tests/mic"), backend);
		let mut analysis = un_motion_microphone::Analysis::new(48000);
		let mut pose = None;
		println!("MIC_READY");
		for n in 0..240 {
			let samples: [f32; 960] = std::array::from_fn(|i| {
				let t = (n * 960 + i) as f32 * std::f32::consts::TAU / 48000.;
				if (20..165).contains(&n) {
					0.04 * ((180. * t).sin() + 0.4 * (720. * t).sin())
				} else {
					0.
				}
			});
			analysis.push(&samples, 1., |m| pose = Some(m));
			worker.send_with_mouth(UNMotionFrame::new(n as u64).into(), pose).unwrap();
			std::thread::sleep(std::time::Duration::from_millis(20));
		}
	}

	#[test]
	fn a_voice_reaches_both_versions_even_when_the_face_is_left_to_another_source() {
		use un_motion_frame_zenoh::{decode_frame, decode_frame_v1, encode_frame, encode_frame_v1};
		let config = crate::ModifierConfig {
			face_enabled: false,
			..Default::default()
		};
		let mut frame = un_motion_frame::UNMotionFrame::new(1);
		let mouth = un_motion_lipsync::Mouth {
			vowels: [0.6, 0.1, 0., 0., 0.],
			closure: 0.2,
		};
		super::apply_modifier_and_voice(&mut super::ModifierPipeline::from_config(&config), &mut frame, Some(mouth));
		assert!(frame.face.is_none());
		let v2 = decode_frame(&encode_frame(&frame).unwrap()).unwrap();
		let v1 = decode_frame_v1(&encode_frame_v1(&frame).unwrap().unwrap()).unwrap();
		assert_eq!(v2.mouth, frame.mouth);
		assert_eq!(v1.mouth, frame.mouth);
	}

	/// 同じ送り手から、同じ PC へは名前付きパイプで、別の PC へは LAN の口で届く。場も口も試験だけの物を使う。
	#[cfg(windows)]
	#[test]
	fn a_frame_crosses_the_named_pipe_and_the_lan_port_with_its_age() {
		use super::*;
		use un_motion_frame_zenoh::local::{open_in, open_lan};
		use un_motion_frame_zenoh::{Subscriber, ZenohSubscriberBackend};
		let place = Place::new(format!("un-motion-test-{}", std::process::id()), 2).unwrap();
		let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
		let endpoint = format!("quic/127.0.0.1:{port}");
		let lan = |listen, connect| Lan {
			pass: Some(un_link_session::lan::Pass::new(&un_link_session::lan::Code::parse("ABCD-EFGH-JKMN").unwrap()).unwrap()),
			listen,
			connect,
			..Lan::default()
		};
		let sender = open_in(&place, &[], Role::Sender, Some(&lan(vec![endpoint.clone()], vec![]))).unwrap();
		assert_eq!(sender.seat, Some(0));
		let receiver = open_in(&place, &[], Role::Receiver, None).unwrap();
		let mut config = ZenohOutputConfig::new("un-tests/pipe");
		config.v1 = true;
		let far = open_lan(&lan(vec![], vec![endpoint])).unwrap();
		let mut backends = [receiver.session, far].map(ZenohSubscriberBackend::from_session);
		let subs = backends
			.each_mut()
			.map(|backend| Subscriber::declare_with_v1(backend, config.topic_strategy()).unwrap());
		let mut worker = ZenohOutputWorker::with_backend(config, ZenohSessionBackend::from_session(sender.session));
		let mut got = [None, None];
		for n in 0..200 {
			let mut frame = UNMotionFrame::new(n);
			let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() as u64;
			frame.header.capture_timestamp_ns = now - 40_000_000;
			frame.parts.left_hand.age_ns = Some(100_000_000);
			worker.send_with_mouth(frame.into(), None).unwrap();
			std::thread::sleep(std::time::Duration::from_millis(20));
			for (got, sub) in got.iter_mut().zip(&subs) {
				// つないだ直後は、版1 の写しが先に届くことがある。経過時間が載るのは版2 だけ。
				let v2 = sub.try_recv_frame().unwrap().filter(|frame| frame.sent_age_ns.is_some());
				*got = v2.or(got.take());
			}
			if got.iter().all(Option::is_some) {
				break;
			}
		}
		for got in got {
			let got = got.expect("a frame");
			assert_eq!(got.header.version_major, 2);
			let age = got.sent_age_ns.unwrap();
			assert!((40_000_000..1_000_000_000).contains(&age), "{age}");
			assert_eq!(got.parts.left_hand.age_ns, Some(100_000_000 + age));
			assert!(got.sender_id.is_some());
		}
	}

	/// 別の PC の役も、この PC の中で行う。LAN へは何も出さない。
	#[test]
	fn another_pc_with_the_same_code_hears_the_motion_even_after_reopening() {
		use super::*;
		use un_motion_frame_zenoh::lan::connect_to;
		use un_motion_frame_zenoh::local::open_lan;
		use un_motion_frame_zenoh::{Subscriber, ZenohSubscriberBackend};
		let code = |text| Code::parse(text).unwrap();
		let mut config = ZenohOutputConfig::new("un-tests/lan");
		config.place = Place::new(format!("un-motion-lan-{}", std::process::id()), 2).unwrap();
		config.lan = Some(LanOutput {
			code: None,
			name: "test".into(),
			ip: Ipv4Addr::LOCALHOST.into(),
		});
		// 合言葉が無い間は待たないが、同じ PC の中へは送れる。
		let mut worker = ZenohOutputWorker::open(config.clone()).unwrap();
		assert!(worker.lan.address.is_none() && worker.lan.error.is_some());
		worker.send_frame(UNMotionFrame::new(0).into()).unwrap();
		drop(worker);

		config.lan.as_mut().unwrap().code = Some(code("ABCD-EFGH-JKMN"));
		assert!(!format!("{config:?}").contains("ABCD"));
		let mut worker = ZenohOutputWorker::open(config.clone()).unwrap();
		let address = worker.lan.address.clone().unwrap();
		let listener = |text| {
			let session = open_lan(&Lan {
				pass: Some(Pass::new(&code(text)).unwrap()),
				connect: vec![connect_to(address.parse().unwrap())],
				..Lan::default()
			});
			ZenohSubscriberBackend::from_session(session.unwrap())
		};
		let (mut friend, mut stranger) = (listener("abcdefghjkmn"), listener("ABCD-EFGH-JKMP"));
		let friend = Subscriber::declare(&mut friend, config.topic_strategy()).unwrap();
		let stranger = Subscriber::declare(&mut stranger, config.topic_strategy()).unwrap();
		let heard = |worker: &mut ZenohOutputWorker| {
			while friend.try_recv_frame().unwrap().is_some() {}
			(0..500).any(|n| {
				worker.send_frame(UNMotionFrame::new(n).into()).unwrap();
				std::thread::sleep(std::time::Duration::from_millis(20));
				friend.try_recv_frame().unwrap().is_some()
			})
		};
		assert!(heard(&mut worker));
		assert_eq!(worker.follow_address().unwrap(), None);
		// PC の住所が変わった時と同じに、開き直す。番号は変わらず、相手は自分でつなぎ直す。
		worker.reopen().unwrap();
		assert_eq!(worker.lan.address.as_ref(), Some(&address));
		assert!(heard(&mut worker));
		// 設定を変えて作り直した時も、同じ番号で待つ。
		drop(worker);
		let mut worker = ZenohOutputWorker::open(config.clone()).unwrap();
		assert_eq!(worker.lan.address.as_ref(), Some(&address));
		assert!(heard(&mut worker));
		assert!(stranger.try_recv_frame().unwrap().is_none());
	}

	#[test]
	fn output_replacement_count_tracks_unsent_frames_not_full_notifications() {
		let (command_tx, _command_rx) = std::sync::mpsc::sync_channel(1);
		let handle = super::ZenohOutputWorkerHandle {
			voice: Default::default(),
			base_key_expr: "test".into(),
			command_tx,
			latest_frame: super::LatestFrameSlot::new(),
			replaced_frames: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
			join: None,
			stop: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
		};
		handle.send(un_motion_frame::UNMotionFrame::new(1)).unwrap();
		handle.send(un_motion_frame::UNMotionFrame::new(2)).unwrap();
		assert_eq!(handle.replaced_frames.load(std::sync::atomic::Ordering::Relaxed), 1);
		let Some(super::ZenohOutputFrame::UnmotionFrame(frame)) = handle.latest_frame.take() else {
			panic!("missing latest frame")
		};
		assert_eq!(frame.header.sequence, 2);
		// The notification is still full, but the data slot has already been consumed.
		handle.send(un_motion_frame::UNMotionFrame::new(3)).unwrap();
		assert_eq!(handle.replaced_frames.load(std::sync::atomic::Ordering::Relaxed), 1);
	}

	use super::*;
	use un_motion_frame::{MotionSignal, MotionSignalValue, SampleState};

	#[test]
	fn listen_endpoint_is_opt_in() {
		let automatic = ZenohOutputConfig::new("un-motion/frame");
		assert_eq!(automatic.listen_endpoint, None);

		let lan = automatic.with_listen_endpoint("tcp/0.0.0.0:47447");
		assert_eq!(lan.listen_endpoint.as_deref(), Some("tcp/0.0.0.0:47447"));
	}

	#[test]
	fn signal_enrich_does_not_synthesize_vmc_body_for_zenoh() {
		let mut frame = UNMotionFrame::new(1);
		frame.signals.push(MotionSignal {
			name: "arm.left.elbow.x".to_string(),
			value: MotionSignalValue::Scalar(-0.2),
			confidence: 1.0,
			state: SampleState::Valid,
			source_index: None,
		});

		let inserted = enrich_frame_with_signal_derived_motion(&mut frame);

		assert!(!inserted);
		assert_eq!(frame.header.coordinate_space, CoordinateSpace::Unknown);
		assert!(frame.body.is_none());
	}

	#[test]
	fn direct_frame_expected_dt_prefers_observed_timestamp_delta() {
		let mut last = None;

		assert_eq!(observe_frame_dt_ns(&mut last, 1_000_000_000), None);
		assert_eq!(observe_frame_dt_ns(&mut last, 1_037_000_000), Some(37_000_000));
		assert_eq!(observe_frame_dt_ns(&mut last, 1_037_000_000), None);
		assert_eq!(observe_frame_dt_ns(&mut last, 1_070_000_000), Some(33_000_000));
	}
}

#[cfg(test)]
#[test]
#[ignore = "synthetic UNLink host, requires private endpoint"]
fn unlink_process() {
	use un_motion_frame::*;
	let rt: unm_link::ProfileRuntimeSettings = serde_json::from_str(&std::env::var("UNLINK_RUNTIME").unwrap()).unwrap();
	let mut config = ZenohOutputConfig::new(rt.zenoh_key_expr.unwrap().trim_end_matches('/'));
	config.place = Place::new(std::env::var("UNLINK_TRIAL").unwrap(), 8).unwrap();
	let mut w = ZenohOutputWorker::open(config).unwrap();
	println!("LINK ready");
	for line in std::io::stdin().lines() {
		let cmd = line.unwrap();
		if cmd == "quit" {
			break;
		}
		let mut f = UNMotionFrame::new(0);
		let mut t = TransformSample {
			translation: None,
			rotation: Some(Quatf {
				x: 0.,
				y: 0.25881904,
				z: 0.,
				w: 0.9659258,
			}),
			scale: None,
			linear_velocity: None,
			angular_velocity: None,
		};
		if cmd == "back" {
			t.rotation.as_mut().unwrap().y *= -1.;
		}
		f.face = Some(FaceMotion {
			confidence: 1.,
			tracking_state: TrackingState::Valid,
			expressions: vec![],
			head: Some(t),
		});
		if cmd == "release" {
			f.parts.face.absence = Some(Absence::Disabled);
			f.face = None;
		}
		if cmd == "lost" {
			f.parts.face.absence = Some(Absence::Occluded);
			f.face = None;
		}
		f.eyes = Some(EyeMotion {
			tracking_state: TrackingState::Valid,
			confidence: 1.,
			left_gaze: None,
			right_gaze: None,
			combined_gaze: Some(GazeSample {
				confidence: 1.,
				source_index: None,
				origin: None,
				target: None,
				direction: Vec3f { x: 0.6, y: 0., z: 0.8 },
			}),
			blink_left: None,
			blink_right: None,
		});
		w.send_frame(f.into()).unwrap();
		println!("LINK sent");
	}
}
