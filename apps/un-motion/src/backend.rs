//! Background worker owning `un-motion-capturer` child processes, loopback HTTP
//! telemetry polling, runtime actions, device enumeration, and UNPM launch.
//!
//! All blocking I/O runs off the `winit` UI thread and reports back via `EventLoopProxy`.

use crate::sky::FACE_STEPS;
use crate::sky::{Figure, Health};
use crate::state::{CapturerView, LanView, LogEntry, LogLevel, app_config_dir};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{BufRead, BufReader};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use un_motion_interfaces::CameraNotice;
use un_motion_profile_schema::{CoreProfileDocument, CoreProfileDocumentProfile, CoreProfileDocumentStore};
use un_motion_record::clip::Clip;

const MAX_STDERR_LINES: usize = 800;
const HEALTHZ_TIMEOUT: Duration = Duration::from_secs(8);
/// 返事や更新がこれだけ途切れたら、固まったと見なす。
const STUCK_AFTER: Duration = Duration::from_secs(3);
const POLL_INTERVAL: Duration = Duration::from_millis(1000);
const HTTP_TIMEOUT: Duration = Duration::from_millis(1500);
const HTTP_ACTION_TIMEOUT: Duration = Duration::from_secs(15);
/// 姿を読む間隔。画面はこれより速く描き直さない。
const FIGURE_INTERVAL: Duration = Duration::from_millis(33);
const FIGURE_TIMEOUT: Duration = Duration::from_millis(400);

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug)]
pub struct DeviceItem {
	pub id: String,
	pub label: String,
}

/// カメラが出せる形の1つ。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatItem {
	pub width: u32,
	pub height: u32,
	pub fps: u32,
	pub pixel: String,
}

#[derive(Debug)]
pub enum BackendCmd {
	LaunchCapturer {
		profile_id: String,
		profile_name: String,
	},
	StopCapturer {
		id: u32,
	},
	StopAll,
	SyncProfileDocument {
		profile_id: String,
	},
	/// 保存していない変更を、動いている物にだけ渡す。ファイルには書かない。
	TryProfile(Box<CoreProfileDocumentProfile>),
	CalibrateNeutral {
		id: u32,
		pose: String,
	},
	BuildFaceHeadModel {
		id: u32,
	},
	/// 表情と目の、`FACE_STEPS` の1つがどれだけ続いているかを聞く。
	MeasureFace {
		id: u32,
		step: usize,
		begin: bool,
	},
	FinishFace {
		id: u32,
	},
	SaveSnapshot {
		id: u32,
	},
	/// 動きを録り始める。
	BeginRecording {
		id: u32,
		/// 送る通りの動きを録る。
		as_sent: bool,
	},
	EndRecording {
		id: u32,
	},
	/// 録った動きの長さを読む。
	ReadClip(String),
	/// 録った動きの一部（ns）を、ほかのアプリの形で書く。
	ExportClip {
		from: PathBuf,
		part: (u64, Option<u64>),
		to: PathBuf,
	},
	RefreshDevices,
	ReadFormats(String),
	ExportLogs {
		content: String,
	},
	RevealDir(PathBuf),
	LaunchUnpm,
	Shutdown,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipInfo {
	pub seconds: f64,
	/// 送った通りの動き。違えば、合わせ方をかける前の動き。
	pub as_sent: bool,
}

#[derive(Debug)]
pub enum BackendEvent {
	CapturersUpdated(Vec<CapturerView>),
	LogsAppended(Vec<LogEntry>),
	Notice(Notice),
	/// 動いている元の、最新の姿。
	Figures(Vec<(u32, Option<Figure>)>),
	Formats(String, Vec<FormatItem>),
	/// 録った動きの様子。読めなければ `None`。
	Clip(String, Option<ClipInfo>),
	/// カメラが選べるシャッターの速さ。2 のべき乗の秒で、両端。選べなければ `None`。
	Shutter(String, Option<(i32, i32)>),
	DevicesUpdated {
		cameras: Vec<DeviceItem>,
		mics: Vec<String>,
	},
	ProfileReloadNeeded(String),
}

/// 利用者に伝える出来事。文にするのは画面の側。
#[derive(Debug)]
pub enum Notice {
	/// 動きの元の `id` と名前。
	LaunchFailed(String, String),
	StoppedItself(String, String),
	Calibrated(u32, bool),
	FaceModel(bool),
	/// 表情と目の、何番目の顔がどれだけ続いているか。聞けなかったら `None`。
	FaceStep(u32, usize, Option<f32>),
	FaceRange(u32, bool),
	Snapshot(Option<PathBuf>),
	/// 録り始めた。始められなければ `None`。
	RecordingBegun(u32, Option<PathBuf>),
	RecordingEnded(u32),
	/// 書いた場所。書けなければ `None`。
	ClipExported(Option<PathBuf>),
	LogsSaved(Option<PathBuf>),
	SyncFailed,
	UnpmMissing,
}

/// 姿を読む係。画面が見えていて、読む相手がいる間だけ動く。
#[derive(Clone, Default)]
pub struct Watch(Arc<(Mutex<WatchState>, Condvar)>);

#[derive(Default)]
struct WatchState {
	shown: bool,
	closing: bool,
	targets: Vec<(u32, SocketAddr)>,
}

impl Watch {
	pub fn show(&self, shown: bool) {
		self.change(|s| s.shown = shown);
	}

	fn change(&self, edit: impl FnOnce(&mut WatchState)) {
		edit(&mut self.0.0.lock().unwrap_or_else(|e| e.into_inner()));
		self.0.1.notify_all();
	}

	/// 読む相手。いない間は眠って待つ。終わる時は `None`。
	fn next(&self) -> Option<Vec<(u32, SocketAddr)>> {
		let state = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
		let state = self
			.0
			.1
			.wait_while(state, |s| !s.closing && (!s.shown || s.targets.is_empty()))
			.unwrap_or_else(|e| e.into_inner());
		(!state.closing).then(|| state.targets.clone())
	}
}

fn watch_loop(watch: &Watch, notify: impl Fn(BackendEvent)) {
	let client = reqwest::blocking::Client::builder()
		.timeout(FIGURE_TIMEOUT)
		.build()
		.expect("build http client");
	while let Some(targets) = watch.next() {
		let started = Instant::now();
		let figures = targets.into_iter().map(|(id, addr)| (id, fetch_figure(&client, addr))).collect();
		notify(BackendEvent::Figures(figures));
		thread::sleep(FIGURE_INTERVAL.saturating_sub(started.elapsed()));
	}
}

fn fetch_figure(client: &reqwest::blocking::Client, addr: SocketAddr) -> Option<Figure> {
	let reply = client.get(format!("http://{addr}/api/runtime/figure")).send().ok()?;
	(reply.status() == reqwest::StatusCode::OK).then(|| reply.json().ok())?
}

pub enum AppEvent {
	Backend(BackendEvent),
	TrayShow,
	TrayStopAll,
	/// 隅のアイコンの「終了」か、更新のために閉じてほしいという UNPM の頼み。
	Quit,
}

#[derive(Clone, Debug)]
struct TelemetrySample {
	at: Instant,
	zenoh_frames: u64,
	vmc_datagrams: u64,
	osc_datagrams: u64,
	capture_frames: u64,
	infer_frames: u64,
	/// 使った CPU の合計。
	cpu: Duration,
}

struct ManagedChild {
	id: u32,
	name: String,
	profile_id: String,
	bind_addr: SocketAddr,
	pid: u32,
	started_at: Instant,
	child: Child,
	stderr_buf: Arc<Mutex<VecDeque<String>>>,
	prev_sample: Option<TelemetrySample>,
	zenoh_fps: f32,
	vmc_fps: f32,
	osc_fps: f32,
	capture_fps: f32,
	inference_fps: f32,
	cpu: f32,
	health: Health,
	seen: BTreeSet<String>,
	notices: Vec<CameraNotice>,
	lan: Option<LanView>,
	recording: bool,
	finished: bool,
	/// 最後に新しい様子を聞けた時刻と、その様子が作られた時刻。
	heard: Instant,
	stamp: u64,
}

impl ManagedChild {
	/// 様子が新しくなっていれば `true`。返事だけして中が止まっている時は、同じ時刻の物が届き続ける。
	fn hear(&mut self, snap: Option<&serde_json::Value>, now: Instant) -> bool {
		let stamp = snap.and_then(|s| s.get("generated_at_ns")?.as_u64()).unwrap_or(self.stamp);
		if stamp != self.stamp {
			(self.stamp, self.heard) = (stamp, now);
			return true;
		}
		if self.health != Health::Silent && now.duration_since(self.heard) >= STUCK_AFTER {
			self.health = Health::Stuck;
			self.seen.clear();
			self.notices.clear();
			self.lan = None;
			self.prev_sample = None;
			(self.zenoh_fps, self.vmc_fps, self.osc_fps) = (0., 0., 0.);
			(self.capture_fps, self.inference_fps, self.cpu) = (0., 0., 0.);
		}
		false
	}

	fn to_view(&self) -> CapturerView {
		CapturerView {
			id: self.id,
			name: self.name.clone(),
			profile_id: self.profile_id.clone(),
			zenoh_fps: self.zenoh_fps,
			vmc_fps: self.vmc_fps,
			osc_fps: self.osc_fps,
			capture_fps: self.capture_fps,
			inference_fps: self.inference_fps,
			cpu: self.cpu,
			health: self.health,
			seen: self.seen.clone(),
			notices: self.notices.clone(),
			lan: self.lan.clone(),
			recording: self.recording,
			finished: self.finished,
			age: self.started_at.elapsed(),
		}
	}
}

pub fn spawn_backend(notify: impl Fn(BackendEvent) + Clone + Send + 'static) -> (mpsc::Sender<BackendCmd>, Watch, thread::JoinHandle<()>) {
	let (tx, rx) = mpsc::channel::<BackendCmd>();
	let watch = Watch::default();
	let (reader, tell) = (watch.clone(), notify.clone());
	thread::Builder::new()
		.name("un-motion-figure".into())
		.spawn(move || watch_loop(&reader, tell))
		.expect("spawn figure thread");
	let keeper = watch.clone();
	let worker = thread::Builder::new()
		.name("un-motion-backend".into())
		.spawn(move || {
			worker_loop(rx, notify, &keeper);
			keeper.change(|s| s.closing = true);
		})
		.expect("spawn backend thread");
	(tx, watch, worker)
}

/// この PC の時計での、年月日と時分秒。
#[cfg(windows)]
fn local_time() -> [u16; 6] {
	#[link(name = "kernel32")]
	unsafe extern "system" {
		fn GetLocalTime(time: *mut [u16; 8]);
	}
	let mut t = [0u16; 8];
	// SAFETY: SYSTEMTIME は u16 が 8 つで、呼び出しの間だけ書き込まれる。
	unsafe { GetLocalTime(&mut t) };
	[t[0], t[1], t[3], t[4], t[5], t[6]]
}

/// 世界標準時での、年月日と時分秒。
#[cfg(not(windows))]
fn local_time() -> [u16; 6] {
	let s = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
	// Howard Hinnant の civil_from_days。
	let z = s / 86_400 + 719_468;
	let (era, doe) = (z / 146_097, z % 146_097);
	let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
	let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
	let mp = (5 * doy + 2) / 153;
	let month = if mp < 10 { mp + 3 } else { mp - 9 };
	let year = yoe + era * 400 + u64::from(month <= 2);
	let day = doy - (153 * mp + 2) / 5 + 1;
	[year, month, day, s / 3600 % 24, s / 60 % 60, s % 60].map(|v| v as u16)
}

pub fn now_hms() -> String {
	let [_, _, _, h, m, s] = local_time();
	format!("{h:02}:{m:02}:{s:02}")
}

/// ファイルの名前に使う、今の日時。
fn stamp() -> String {
	let [year, month, day, h, m, s] = local_time();
	format!("{year}{month:02}{day:02}-{h:02}{m:02}{s:02}")
}

fn log_entry(level: LogLevel, source: &str, message: impl Into<String>) -> LogEntry {
	LogEntry {
		time: now_hms(),
		level,
		text: format!("[{source}] {}", message.into()),
	}
}

fn worker_loop(rx: mpsc::Receiver<BackendCmd>, notify: impl Fn(BackendEvent) + Clone + Send + 'static, watch: &Watch) {
	let push_capturers = |children: &BTreeMap<u32, ManagedChild>, notify: &dyn Fn(BackendEvent)| {
		watch.change(|s| s.targets = children.values().map(|c| (c.id, c.bind_addr)).collect());
		notify(BackendEvent::CapturersUpdated(
			children.values().map(ManagedChild::to_view).collect(),
		));
	};
	let client = reqwest::blocking::Client::builder()
		.timeout(HTTP_TIMEOUT)
		.build()
		.expect("build http client");
	let mut next_id: u32 = 1;
	let mut children: BTreeMap<u32, ManagedChild> = BTreeMap::new();
	let mut last_poll = Instant::now();

	// Initial device discovery off the UI thread.
	let (cameras, mics) = enumerate_devices();
	notify(BackendEvent::DevicesUpdated { cameras, mics });

	loop {
		match rx.recv_timeout(Duration::from_millis(250)) {
			Ok(cmd) => match cmd {
				BackendCmd::LaunchCapturer { profile_id, profile_name } => {
					if children.values().any(|c| c.profile_id == profile_id) {
						continue;
					}
					match launch_capturer(&client, next_id, &profile_id, &profile_name) {
						Ok(mc) => {
							next_id = next_id.saturating_add(1);
							notify(BackendEvent::LogsAppended(vec![log_entry(
								LogLevel::Info,
								&format!("capturer#{}", mc.id),
								format!("Started {profile_name} (PID {} @ {})", mc.pid, mc.bind_addr),
							)]));
							children.insert(mc.id, mc);
							push_capturers(&children, &notify);
						}
						Err(err) => {
							notify(BackendEvent::LogsAppended(vec![log_entry(LogLevel::Error, "launch", err.clone())]));
							notify(BackendEvent::Notice(Notice::LaunchFailed(profile_id, profile_name)));
						}
					}
				}
				BackendCmd::StopCapturer { id } => {
					if let Some(mut mc) = children.remove(&id) {
						stop_child(&client, &mut mc);
						notify(BackendEvent::LogsAppended(vec![log_entry(
							LogLevel::Info,
							&format!("capturer#{id}"),
							format!("Stopped {}", mc.name),
						)]));
						push_capturers(&children, &notify);
					}
				}
				BackendCmd::StopAll => {
					let mut logs = Vec::new();
					for (id, mc) in stop_children(&client, &mut children) {
						logs.push(log_entry(LogLevel::Info, &format!("capturer#{id}"), format!("Stopped {}", mc.name)));
					}
					if !logs.is_empty() {
						notify(BackendEvent::LogsAppended(logs));
					}
					push_capturers(&children, &notify);
				}
				cmd @ (BackendCmd::SyncProfileDocument { .. } | BackendCmd::TryProfile(_)) => {
					let store = CoreProfileDocumentStore::from_user_dir(app_config_dir());
					if let Ok(mut doc) = store.load() {
						let profile_id = match cmd {
							BackendCmd::TryProfile(profile) => {
								let id = profile.id.clone();
								match doc.profiles.iter_mut().find(|p| p.id == id) {
									Some(p) => *p = *profile,
									None => doc.profiles.push(*profile),
								}
								id
							}
							BackendCmd::SyncProfileDocument { profile_id } => profile_id,
							_ => continue,
						};
						for mc in children.values_mut().filter(|c| c.profile_id == profile_id) {
							let sent = push_doc_sync(&client, mc.bind_addr, &doc, &profile_id);
							// 作り直している間は返事が止まる。固まったとは数えない。
							mc.heard = Instant::now();
							if let Err(err) = sent {
								notify(BackendEvent::LogsAppended(vec![log_entry(
									LogLevel::Warn,
									&format!("capturer#{}", mc.id),
									format!("Profile hot-sync failed: {err}"),
								)]));
								notify(BackendEvent::Notice(Notice::SyncFailed));
							}
						}
					}
				}
				BackendCmd::CalibrateNeutral { id, pose } => {
					if let Some(mc) = children.get(&id) {
						let (addr, pid) = (mc.bind_addr, mc.profile_id.clone());
						match post_runtime_profile_action(
							&client,
							addr,
							"/api/runtime/calibration/neutral",
							&pid,
							Some(serde_json::json!({ "pose": pose, "validSampleCount": 45 })),
						) {
							Ok(msg) => {
								notify(BackendEvent::Notice(Notice::Calibrated(id, true)));
								notify(BackendEvent::LogsAppended(vec![log_entry(
									LogLevel::Info,
									&format!("capturer#{id}"),
									msg,
								)]));
								notify(BackendEvent::ProfileReloadNeeded(pid));
							}
							Err(err) => {
								notify(BackendEvent::Notice(Notice::Calibrated(id, false)));
								notify(BackendEvent::LogsAppended(vec![log_entry(
									LogLevel::Error,
									&format!("capturer#{id}"),
									err,
								)]));
							}
						}
					}
				}
				BackendCmd::MeasureFace { id, step, begin } => {
					if let Some(mc) = children.get(&id) {
						let result = ask_face_step(&client, mc, FACE_STEPS[step].0, begin);
						notify(BackendEvent::Notice(Notice::FaceStep(id, step, result.as_ref().ok().copied())));
						if let Err(err) = result {
							let tag = format!("capturer#{id}");
							notify(BackendEvent::LogsAppended(vec![log_entry(LogLevel::Warn, &tag, err)]));
						}
					}
				}
				BackendCmd::FinishFace { id } => {
					if let Some(mc) = children.get(&id) {
						let (addr, pid) = (mc.bind_addr, mc.profile_id.clone());
						let result = post_runtime_profile_action(&client, addr, "/api/runtime/face-range/finish", &pid, None);
						let ok = result.is_ok();
						let (level, text) = match result {
							Ok(text) => (LogLevel::Info, text),
							Err(text) => (LogLevel::Warn, text),
						};
						if ok {
							notify(BackendEvent::ProfileReloadNeeded(pid));
						}
						// 読み直した後に伝える。何が読み取れたかは、設定にある。
						notify(BackendEvent::Notice(Notice::FaceRange(id, ok)));
						notify(BackendEvent::LogsAppended(vec![log_entry(level, &format!("capturer#{id}"), text)]));
					}
				}
				BackendCmd::BuildFaceHeadModel { id } => {
					if let Some(mc) = children.get(&id) {
						let (addr, pid) = (mc.bind_addr, mc.profile_id.clone());
						match post_runtime_profile_action(
							&client,
							addr,
							"/api/runtime/face-pose-model/build",
							&pid,
							Some(serde_json::json!({ "validSampleCount": 45 })),
						) {
							Ok(msg) => {
								notify(BackendEvent::Notice(Notice::FaceModel(true)));
								notify(BackendEvent::LogsAppended(vec![log_entry(
									LogLevel::Info,
									&format!("capturer#{id}"),
									msg,
								)]));
								notify(BackendEvent::ProfileReloadNeeded(pid));
							}
							Err(err) => {
								notify(BackendEvent::Notice(Notice::FaceModel(false)));
								notify(BackendEvent::LogsAppended(vec![log_entry(
									LogLevel::Error,
									&format!("capturer#{id}"),
									err,
								)]));
							}
						}
					}
				}
				BackendCmd::SaveSnapshot { id } => {
					if let Some(mc) = children.get(&id) {
						match save_snapshot(&client, mc.bind_addr) {
							Ok(path) => {
								let msg = format!("Snapshot saved: {}", path.display());
								notify(BackendEvent::Notice(Notice::Snapshot(Some(path))));
								notify(BackendEvent::LogsAppended(vec![log_entry(
									LogLevel::Info,
									&format!("capturer#{id}"),
									msg,
								)]));
							}
							Err(err) => {
								notify(BackendEvent::Notice(Notice::Snapshot(None)));
								notify(BackendEvent::LogsAppended(vec![log_entry(
									LogLevel::Error,
									&format!("capturer#{id}"),
									err,
								)]));
							}
						}
					}
				}
				BackendCmd::BeginRecording { id, as_sent } => {
					if let Some(mc) = children.get(&id) {
						let name = stamp();
						let begun = ask(
							&client,
							mc,
							"/api/runtime/recording/begin",
							&serde_json::json!({ "name": name, "asSent": as_sent }),
						)
						.and_then(|body| body["path"].as_str().map(PathBuf::from).ok_or_else(|| "missing path".into()));
						if let Err(err) = &begun {
							let tag = format!("capturer#{id}");
							notify(BackendEvent::LogsAppended(vec![log_entry(LogLevel::Error, &tag, err)]));
						}
						notify(BackendEvent::Notice(Notice::RecordingBegun(id, begun.ok())));
					}
				}
				BackendCmd::EndRecording { id } => {
					if let Some(mc) = children.get(&id)
						&& let Err(err) = ask(&client, mc, "/api/runtime/recording/end", &serde_json::json!({}))
					{
						let tag = format!("capturer#{id}");
						notify(BackendEvent::LogsAppended(vec![log_entry(LogLevel::Error, &tag, err)]));
					}
					// 途中までは残っているので、終えられなくても使えるようにする。
					notify(BackendEvent::Notice(Notice::RecordingEnded(id)));
				}
				BackendCmd::ReadClip(path) => {
					// 長い動きは読むのに時間がかかるので、ほかの仕事を待たせない。
					let notify = notify.clone();
					thread::spawn(move || {
						let info = match Clip::open(Path::new(&path)) {
							Ok(clip) => Some(ClipInfo {
								seconds: clip.length() as f64 / 1e9,
								as_sent: clip.as_sent(),
							}),
							Err(err) => {
								let entry = log_entry(LogLevel::Warn, "recording", format!("{err:#}"));
								notify(BackendEvent::LogsAppended(vec![entry]));
								None
							}
						};
						notify(BackendEvent::Clip(path, info));
					});
				}
				BackendCmd::ExportClip { from, part, to } => {
					let notify = notify.clone();
					thread::spawn(move || {
						let saved = Clip::open(&from).and_then(|mut clip| un_motion_record::exchange::save(&mut clip, part.0, part.1, &to));
						let done = match saved {
							Ok(()) => Some(to),
							Err(err) => {
								let entry = log_entry(LogLevel::Error, "recording", format!("{err:#}"));
								notify(BackendEvent::LogsAppended(vec![entry]));
								None
							}
						};
						notify(BackendEvent::Notice(Notice::ClipExported(done)));
					});
				}
				BackendCmd::RefreshDevices => {
					let (cameras, mics) = enumerate_devices();
					let msg = format!("Detected {} camera(s), {} microphone(s)", cameras.len(), mics.len());
					notify(BackendEvent::DevicesUpdated { cameras, mics });
					notify(BackendEvent::LogsAppended(vec![log_entry(LogLevel::Info, "devices", msg)]));
				}
				BackendCmd::ReadFormats(id) => {
					let list = camera_formats(&id);
					notify(BackendEvent::Shutter(id.clone(), camera_shutter(&id)));
					notify(BackendEvent::Formats(id, list));
				}
				BackendCmd::ExportLogs { content } => match export_logs(&content) {
					Ok(path) => {
						let msg = format!("Logs exported: {}", path.display());
						notify(BackendEvent::Notice(Notice::LogsSaved(Some(path))));
						notify(BackendEvent::LogsAppended(vec![log_entry(LogLevel::Info, "logs", msg)]));
					}
					Err(err) => {
						notify(BackendEvent::Notice(Notice::LogsSaved(None)));
						notify(BackendEvent::LogsAppended(vec![log_entry(LogLevel::Error, "logs", err)]));
					}
				},
				BackendCmd::RevealDir(dir) => {
					let _ = std::fs::create_dir_all(&dir);
					reveal_dir(&dir);
				}
				BackendCmd::LaunchUnpm => match un_packagemanager::bundled("un-motion", true) {
					Ok(true) => {}
					Ok(false) => notify(BackendEvent::Notice(Notice::UnpmMissing)),
					Err(err) => {
						notify(BackendEvent::Notice(Notice::UnpmMissing));
						notify(BackendEvent::LogsAppended(vec![log_entry(
							LogLevel::Error,
							"unpm",
							err.to_string(),
						)]));
					}
				},
				BackendCmd::Shutdown => {
					stop_children(&client, &mut children);
					break;
				}
			},
			Err(mpsc::RecvTimeoutError::Timeout) => {}
			Err(mpsc::RecvTimeoutError::Disconnected) => break,
		}

		if last_poll.elapsed() >= POLL_INTERVAL && !children.is_empty() {
			last_poll = Instant::now();
			let mut exited = Vec::new();
			let mut new_logs = Vec::new();

			for (&id, mc) in &mut children {
				// Drain any new stderr lines.
				let lines = mc.stderr_buf.lock().map(|mut buf| std::mem::take(&mut *buf)).unwrap_or_default();
				for line in lines {
					let level = if line.contains("ERROR") || line.contains("error:") {
						LogLevel::Error
					} else if line.contains("WARN") {
						LogLevel::Warn
					} else {
						LogLevel::Info
					};
					new_logs.push(log_entry(level, &format!("capturer#{id}"), line));
				}

				if let Ok(Some(status)) = mc.child.try_wait() {
					exited.push((id, mc.profile_id.clone(), mc.name.clone(), status.code()));
					continue;
				}

				let snap = fetch_snapshot(&client, mc.bind_addr).ok();
				if mc.hear(snap.as_ref(), Instant::now())
					&& let Some(snap) = snap
				{
					if let Some(sample) = extract_sample(&snap, cpu_time(&mc.child)) {
						if let Some(prev) = &mc.prev_sample {
							let (zf, vf, of, cf, inf) = compute_fps(prev, &sample);
							mc.zenoh_fps = zf;
							mc.vmc_fps = vf;
							mc.osc_fps = of;
							mc.capture_fps = cf;
							mc.inference_fps = inf;
							mc.cpu = cpu_share(prev, &sample);
						}
						mc.prev_sample = Some(sample);
					}
					(mc.health, mc.seen) = extract_health(&snap);
					mc.notices = extract_notices(&snap);
					mc.lan = extract_lan(&snap);
					(mc.recording, mc.finished) = extract_clip(&snap);
				}
			}

			for (id, profile_id, name, code) in exited {
				children.remove(&id);
				notify(BackendEvent::Notice(Notice::StoppedItself(profile_id, name.clone())));
				new_logs.push(log_entry(
					if code == Some(0) { LogLevel::Info } else { LogLevel::Warn },
					&format!("capturer#{id}"),
					format!("{name} exited (code={code:?})"),
				));
			}

			if !new_logs.is_empty() {
				notify(BackendEvent::LogsAppended(new_logs));
			}
			push_capturers(&children, &notify);
		}
	}
}

pub fn find_capturer_exe_in(exe_dir: Option<&Path>, repo_root: Option<&Path>) -> Option<PathBuf> {
	let name = if cfg!(windows) {
		"un-motion-capturer.exe"
	} else {
		"un-motion-capturer"
	};
	if let Some(dir) = exe_dir {
		let sibling = dir.join(name);
		if sibling.is_file() {
			return Some(sibling);
		}
	}
	if let Some(root) = repo_root {
		for rel in ["target/review/release", "target/review/debug", "target/release", "target/debug"] {
			let candidate = root.join(rel).join(name);
			if candidate.is_file() {
				return Some(candidate);
			}
		}
	}
	None
}

#[cfg(debug_assertions)]
fn dev_repo_root() -> Option<PathBuf> {
	Path::new(env!("CARGO_MANIFEST_DIR")).parent()?.parent().map(Path::to_path_buf)
}

/// Released programs only look beside themselves and never carry the builder's folder.
#[cfg(not(debug_assertions))]
fn dev_repo_root() -> Option<PathBuf> {
	None
}

fn reserve_loopback_addr() -> Result<SocketAddr, String> {
	let listener = TcpListener::bind((IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).map_err(|e| format!("bind loopback port: {e}"))?;
	listener.local_addr().map_err(|e| format!("local_addr: {e}"))
}

fn launch_capturer(client: &reqwest::blocking::Client, id: u32, profile_id: &str, profile_name: &str) -> Result<ManagedChild, String> {
	let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
	let exe = find_capturer_exe_in(exe_dir.as_deref(), dev_repo_root().as_deref())
		.ok_or_else(|| "un-motion-capturer executable not found next to app or in target/".to_string())?;
	let cwd = exe.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();

	for attempt in 0..3 {
		let bind_addr = reserve_loopback_addr()?;
		let mut cmd = Command::new(&exe);
		cmd.current_dir(&cwd)
			.arg("--bind")
			.arg(bind_addr.to_string())
			.arg("--api-workers")
			.arg("2")
			.arg("--active-profile")
			.arg(profile_id)
			.arg("--with-tray=false")
			.stdin(Stdio::null())
			.stdout(Stdio::null())
			.stderr(Stdio::piped());
		#[cfg(windows)]
		{
			use std::os::windows::process::CommandExt;
			cmd.creation_flags(CREATE_NO_WINDOW);
		}
		let mut child = cmd.spawn().map_err(|e| format!("spawn {}: {e}", exe.display()))?;
		if let Err(error) = crate::leash::hold(&child) {
			let _ = child.kill();
			let _ = child.wait();
			return Err(format!("tie the capturer to this window: {error}"));
		}
		let stderr_buf = spawn_stderr_reader(child.stderr.take());
		let started_at = Instant::now();
		if wait_for_healthz(client, bind_addr, &mut child).is_ok() {
			if let Some(reason) = start_failure(client, bind_addr) {
				let _ = child.kill();
				let _ = child.wait();
				return Err(reason);
			}
			let pid = child.id();
			return Ok(ManagedChild {
				id,
				name: profile_name.to_string(),
				profile_id: profile_id.to_string(),
				bind_addr,
				pid,
				started_at,
				child,
				stderr_buf,
				prev_sample: None,
				zenoh_fps: 0.,
				vmc_fps: 0.,
				osc_fps: 0.,
				capture_fps: 0.,
				inference_fps: 0.,
				cpu: 0.,
				health: Health::Silent,
				seen: BTreeSet::new(),
				notices: Vec::new(),
				lan: None,
				recording: false,
				finished: false,
				heard: started_at,
				stamp: 0,
			});
		}
		let _ = child.kill();
		let _ = child.wait();
		if attempt == 2 {
			return Err(format!("Capturer failed health check on {bind_addr}"));
		}
	}
	Err("Capturer launch exhausted retries".into())
}

fn spawn_stderr_reader(stderr: Option<ChildStderr>) -> Arc<Mutex<VecDeque<String>>> {
	let buf = Arc::new(Mutex::new(VecDeque::with_capacity(MAX_STDERR_LINES)));
	if let Some(stream) = stderr {
		let shared = buf.clone();
		thread::spawn(move || {
			let reader = BufReader::new(stream);
			for line in reader.lines().map_while(Result::ok) {
				if let Ok(mut q) = shared.lock() {
					if q.len() >= MAX_STDERR_LINES {
						q.pop_front();
					}
					q.push_back(line);
				}
			}
		});
	}
	buf
}

fn wait_for_healthz(client: &reqwest::blocking::Client, addr: SocketAddr, child: &mut Child) -> Result<(), String> {
	let deadline = Instant::now() + HEALTHZ_TIMEOUT;
	let url = format!("http://{addr}/healthz");
	while Instant::now() < deadline {
		if let Ok(Some(status)) = child.try_wait() {
			return Err(format!("exited early with {status}"));
		}
		if let Ok(resp) = client.get(&url).send()
			&& resp.status().is_success()
		{
			return Ok(());
		}
		thread::sleep(Duration::from_millis(120));
	}
	Err("healthz timeout".into())
}

/// 口は開いたのに、動き始められなかった訳。
fn start_failure(client: &reqwest::blocking::Client, addr: SocketAddr) -> Option<String> {
	let reply: serde_json::Value = client.get(format!("http://{addr}/api/status")).send().ok()?.json().ok()?;
	let health = reply.get("status")?.get("health")?.as_str()?;
	health.starts_with("failed").then(|| health.to_owned())
}

/// 同時に止める。順に待つと、更新のために待つ UNPM の 15 秒に収まらない。
fn stop_children(client: &reqwest::blocking::Client, children: &mut BTreeMap<u32, ManagedChild>) -> BTreeMap<u32, ManagedChild> {
	let mut stopped = std::mem::take(children);
	thread::scope(|scope| {
		for mc in stopped.values_mut() {
			scope.spawn(move || stop_child(client, mc));
		}
	});
	stopped
}

fn stop_child(client: &reqwest::blocking::Client, mc: &mut ManagedChild) {
	let url = format!("http://{}/api/core/exit", mc.bind_addr);
	let _ = client.post(&url).send();
	let deadline = Instant::now() + Duration::from_secs(7);
	while Instant::now() < deadline {
		if matches!(mc.child.try_wait(), Ok(Some(_))) {
			return;
		}
		thread::sleep(Duration::from_millis(60));
	}
	let _ = mc.child.kill();
	let _ = mc.child.wait();
}

fn fetch_snapshot(client: &reqwest::blocking::Client, addr: SocketAddr) -> Result<serde_json::Value, String> {
	let url = format!("http://{addr}/api/runtime/snapshot");
	let resp = client.get(&url).send().map_err(|e| e.to_string())?;
	if !resp.status().is_success() {
		return Err(format!("HTTP {}", resp.status()));
	}
	let body: serde_json::Value = resp.json().map_err(|e| e.to_string())?;
	body.get("snapshot")
		.and_then(|s| s.get("runtime"))
		.filter(|v| !v.is_null())
		.cloned()
		.ok_or_else(|| "missing snapshot.runtime".into())
}

fn push_doc_sync(client: &reqwest::blocking::Client, addr: SocketAddr, doc: &CoreProfileDocument, profile_id: &str) -> Result<(), String> {
	let url = format!("http://{addr}/api/profiles/document/sync");
	let body = serde_json::json!({ "selection": doc, "expectedProfileId": profile_id });
	// 動いている物を作り直すことがあるので、長めに待つ。
	let resp = client
		.put(&url)
		.timeout(HTTP_ACTION_TIMEOUT)
		.json(&body)
		.send()
		.map_err(|e| e.to_string())?;
	if resp.status().is_success() {
		Ok(())
	} else {
		Err(format!("HTTP {}", resp.status()))
	}
}

fn ask_face_step(client: &reqwest::blocking::Client, mc: &ManagedChild, step: &str, begin: bool) -> Result<f32, String> {
	let body = ask(
		client,
		mc,
		"/api/runtime/face-range/step",
		&serde_json::json!({ "step": step, "begin": begin }),
	)?;
	body["held"].as_f64().map(|v| v as f32).ok_or_else(|| "missing held".into())
}

fn ask(client: &reqwest::blocking::Client, mc: &ManagedChild, path: &str, body: &serde_json::Value) -> Result<serde_json::Value, String> {
	let resp = client
		.post(format!("http://{}{path}", mc.bind_addr))
		.query(&[("expectedProfileId", mc.profile_id.as_str())])
		.json(body)
		.timeout(HTTP_ACTION_TIMEOUT)
		.send()
		.map_err(|e| e.to_string())?;
	if !resp.status().is_success() {
		return Err(resp.text().unwrap_or_default());
	}
	resp.json().map_err(|e| e.to_string())
}

fn post_runtime_profile_action(
	client: &reqwest::blocking::Client,
	addr: SocketAddr,
	path: &str,
	profile_id: &str,
	body: Option<serde_json::Value>,
) -> Result<String, String> {
	let url = format!("http://{addr}{path}");
	let mut req = client
		.post(&url)
		.query(&[("expectedProfileId", profile_id)])
		.timeout(HTTP_ACTION_TIMEOUT);
	if let Some(b) = body {
		req = req.json(&b);
	}
	let resp = req.send().map_err(|e| e.to_string())?;
	if !resp.status().is_success() {
		return Err(format!("HTTP {}", resp.status()));
	}
	let json: serde_json::Value = resp.json().map_err(|e| e.to_string())?;
	if let Some(sel) = json.get("selection")
		&& let Ok(doc) = serde_json::from_value::<CoreProfileDocument>(sel.clone())
	{
		let store = CoreProfileDocumentStore::from_user_dir(app_config_dir());
		let _ = store.update(|existing| {
			if let Some(updated) = doc.profiles.iter().find(|p| p.id == profile_id)
				&& let Some(target) = existing.profiles.iter_mut().find(|p| p.id == profile_id)
			{
				crate::source::take_measured(target, updated).map_err(std::io::Error::other)?;
			}
			Ok(())
		});
	}
	Ok(format!("Completed {path}"))
}

fn save_snapshot(client: &reqwest::blocking::Client, addr: SocketAddr) -> Result<PathBuf, String> {
	let url = format!("http://{addr}/api/runtime/unmf/pose");
	let resp = client.get(&url).timeout(HTTP_ACTION_TIMEOUT).send().map_err(|e| e.to_string())?;
	if !resp.status().is_success() {
		return Err(format!("HTTP {}", resp.status()));
	}
	let payload: serde_json::Value = resp.json().map_err(|e| e.to_string())?;
	let logs_dir = app_config_dir().join("logs");
	std::fs::create_dir_all(&logs_dir).map_err(|e| e.to_string())?;
	let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
	let path = logs_dir.join(format!("unmf-snapshot-{ts}.json"));
	let pretty = serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?;
	std::fs::write(&path, pretty).map_err(|e| e.to_string())?;
	Ok(path)
}

fn extract_sample(snapshot: &serde_json::Value, cpu: Duration) -> Option<TelemetrySample> {
	let t = snapshot.get("output_telemetry")?;
	let zenoh_frames = t
		.get("zenoh")
		.and_then(|v| v.get("sent_frames"))
		.and_then(|v| v.as_u64())
		.unwrap_or(0);
	let vmc_datagrams = t
		.get("vmc")
		.and_then(|v| v.get("sent_datagrams"))
		.and_then(|v| v.as_u64())
		.unwrap_or(0);
	let osc_datagrams = t
		.get("vrc_osc")
		.and_then(|v| v.get("sent_datagrams"))
		.and_then(|v| v.as_u64())
		.unwrap_or(0);
	let (mut capture_frames, mut infer_frames) = (0u64, 0u64);
	if let Some(sources) = t.get("sources").and_then(|v| v.as_array()) {
		for s in sources {
			capture_frames = capture_frames.saturating_add(s.get("raw_received").and_then(|v| v.as_u64()).unwrap_or(0));
			infer_frames = infer_frames.saturating_add(s.get("frames_emitted").and_then(|v| v.as_u64()).unwrap_or(0));
		}
	}
	Some(TelemetrySample {
		at: Instant::now(),
		zenoh_frames,
		vmc_datagrams,
		osc_datagrams,
		capture_frames,
		infer_frames,
		cpu,
	})
}

/// PC 全体の CPU のうち、使った割合。0〜100。
fn cpu_share(prev: &TelemetrySample, cur: &TelemetrySample) -> f32 {
	let all = cur.at.saturating_duration_since(prev.at).as_secs_f64() * std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
	if all < 0.05 {
		return 0.;
	}
	(cur.cpu.saturating_sub(prev.cpu).as_secs_f64() / all * 100.).min(100.) as f32
}

/// 動いている本体が、始まってから使った CPU の合計。分からなければ 0。
#[cfg(windows)]
fn cpu_time(child: &Child) -> Duration {
	use std::os::windows::io::AsRawHandle;
	use windows_sys::Win32::Foundation::FILETIME;
	let mut t = [FILETIME {
		dwLowDateTime: 0,
		dwHighDateTime: 0,
	}; 4];
	let [made, ended, kernel, user] = &mut t;
	// 子の取っ手は、`child` が生きている間は有効。
	let ok = unsafe { windows_sys::Win32::System::Threading::GetProcessTimes(child.as_raw_handle(), made, ended, kernel, user) };
	let ticks = |t: &FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
	if ok == 0 {
		return Duration::ZERO;
	}
	Duration::from_nanos((ticks(&t[2]) + ticks(&t[3])) * 100)
}

#[cfg(not(windows))]
fn cpu_time(_: &Child) -> Duration {
	Duration::ZERO
}

fn compute_fps(prev: &TelemetrySample, cur: &TelemetrySample) -> (f32, f32, f32, f32, f32) {
	let dt = cur.at.saturating_duration_since(prev.at).as_secs_f64();
	if dt < 0.05 {
		return (0., 0., 0., 0., 0.);
	}
	let rate = |a: u64, b: u64| ((b.saturating_sub(a)) as f64 / dt) as f32;
	(
		rate(prev.zenoh_frames, cur.zenoh_frames),
		rate(prev.vmc_datagrams, cur.vmc_datagrams),
		rate(prev.osc_datagrams, cur.osc_datagrams),
		rate(prev.capture_frames, cur.capture_frames),
		rate(prev.infer_frames, cur.infer_frames),
	)
}

/// カメラの写り方で困っている事。本体が新しくて知らない物は、飛ばす。
fn extract_notices(snapshot: &serde_json::Value) -> Vec<CameraNotice> {
	let sources = snapshot.pointer("/output_telemetry/sources").and_then(|v| v.as_array());
	let named = sources
		.into_iter()
		.flatten()
		.filter_map(|s| s.get("notices")?.as_array())
		.flatten()
		.filter_map(|n| serde_json::from_value(n.clone()).ok());
	let all: BTreeSet<CameraNotice> = named.collect();
	all.into_iter().collect()
}

/// 動きを録っているか、1 回だけの再生が終わったか。
fn extract_clip(snapshot: &serde_json::Value) -> (bool, bool) {
	let sources = snapshot.pointer("/output_telemetry/sources").and_then(|v| v.as_array());
	let sources = sources.map(Vec::as_slice).unwrap_or_default();
	(
		sources.iter().any(|s| s["recorded_ms"].as_u64().is_some_and(|ms| ms > 0)),
		sources.iter().any(|s| s["finished"] == true),
	)
}

/// 別の PC を待てているか。待っていないのと、住所が無いのとは、どちらも空で届く。
fn extract_lan(snapshot: &serde_json::Value) -> Option<LanView> {
	let zenoh = snapshot.pointer("/output_telemetry/zenoh")?;
	if let Some(address) = zenoh.get("lan_address").and_then(|v| v.as_str()) {
		return Some(LanView::Open(address.to_owned()));
	}
	Some(if zenoh.get("lan_error").is_some() {
		LanView::Failed
	} else {
		LanView::Alone
	})
}

/// 推定中の所の名前と、入力が生きているか。
fn extract_health(snapshot: &serde_json::Value) -> (Health, BTreeSet<String>) {
	let streams = snapshot
		.get("streams")
		.and_then(|v| v.as_array())
		.map(Vec::as_slice)
		.unwrap_or_default();
	let mut health = Health::Silent;
	let mut seen = BTreeSet::new();
	for stream in streams {
		match stream.get("health") {
			Some(v) if v == "Live" => health = Health::Live,
			Some(v) if v.get("Stale").is_some() && health == Health::Silent => health = Health::Stale,
			_ => {}
		}
		for (name, part) in stream.get("part_diagnostics").and_then(|v| v.as_object()).into_iter().flatten() {
			if part.get("status").is_some_and(|s| s == "estimated") {
				seen.insert(name.clone());
			}
		}
	}
	(health, seen)
}

/// カメラの映像は開かず、出せる形だけをたずねる。
#[cfg(target_os = "windows")]
fn camera_formats(id: &str) -> Vec<FormatItem> {
	let list = un_motion_input_webcam_directshow::list_directshow_capture_formats(id).unwrap_or_default();
	let mut out: Vec<FormatItem> = Vec::new();
	for f in list {
		let item = FormatItem {
			width: f.width,
			height: f.height,
			fps: f.fps.unwrap_or(0),
			pixel: f.pixel_format,
		};
		if !out.contains(&item) {
			out.push(item);
		}
	}
	out
}

#[cfg(target_os = "windows")]
fn camera_shutter(id: &str) -> Option<(i32, i32)> {
	let found = un_motion_input_webcam_directshow::exposure(id).ok().flatten()?;
	Some((found.min, found.max))
}

#[cfg(not(target_os = "windows"))]
fn camera_shutter(_id: &str) -> Option<(i32, i32)> {
	None
}

#[cfg(not(target_os = "windows"))]
fn camera_formats(_id: &str) -> Vec<FormatItem> {
	Vec::new()
}

fn enumerate_devices() -> (Vec<DeviceItem>, Vec<String>) {
	let mut cameras = Vec::new();
	#[cfg(target_os = "windows")]
	{
		if let Ok(list) = un_motion_input_webcam_directshow::list_directshow_devices() {
			for d in list {
				cameras.push(DeviceItem { id: d.id, label: d.name });
			}
		}
	}
	let mut mics = Vec::new();
	use cpal::traits::{DeviceTrait, HostTrait};
	if let Ok(devs) = cpal::default_host().input_devices() {
		for d in devs {
			if let Ok(name) = d.name()
				&& !name.is_empty()
				&& !mics.contains(&name)
			{
				mics.push(name);
			}
		}
	}
	mics.sort();
	(cameras, mics)
}

fn export_logs(content: &str) -> Result<PathBuf, String> {
	let dir = app_config_dir().join("logs");
	std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
	let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
	let path = dir.join(format!("un-motion-logs-{ts}.txt"));
	std::fs::write(&path, content).map_err(|e| e.to_string())?;
	Ok(path)
}

fn reveal_dir(dir: &Path) {
	#[cfg(windows)]
	{
		let _ = Command::new("explorer.exe").arg(dir).spawn();
	}
	#[cfg(not(windows))]
	{
		let _ = Command::new("xdg-open").arg(dir).spawn();
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn find_capturer_prefers_sibling_then_target_review() {
		let exe = tempfile::tempdir().unwrap();
		let repo = tempfile::tempdir().unwrap();
		let name = if cfg!(windows) {
			"un-motion-capturer.exe"
		} else {
			"un-motion-capturer"
		};
		assert_eq!(find_capturer_exe_in(Some(exe.path()), Some(repo.path())), None);

		let rev_dir = repo.path().join("target/review/debug");
		std::fs::create_dir_all(&rev_dir).unwrap();
		let rev_exe = rev_dir.join(name);
		std::fs::write(&rev_exe, b"rev").unwrap();
		assert_eq!(find_capturer_exe_in(Some(exe.path()), Some(repo.path())), Some(rev_exe));

		let sib_exe = exe.path().join(name);
		std::fs::write(&sib_exe, b"sib").unwrap();
		assert_eq!(find_capturer_exe_in(Some(exe.path()), Some(repo.path())), Some(sib_exe));
	}

	#[test]
	fn part_states_are_read_from_the_shape_the_capturer_sends() {
		let snap = serde_json::json!({ "streams": [{ "health": "Live", "part_diagnostics": {
			"Head": { "group": "Head", "status": "estimated", "confidence": 0.9 },
			"RightHand": { "group": "RightHand", "status": "recovering", "confidence": 0.25 },
		}}]});
		let (health, seen) = extract_health(&snap);
		assert_eq!(health, Health::Live);
		assert_eq!(seen.into_iter().collect::<Vec<_>>(), ["Head"]);
		let stale = serde_json::json!({ "streams": [{ "health": { "Stale": { "stale_for_ns": 5 } } }] });
		assert_eq!(extract_health(&stale).0, Health::Stale);
	}

	#[test]
	fn camera_notices_are_read_in_order_and_unknown_ones_are_skipped() {
		let snap = serde_json::json!({ "output_telemetry": { "sources": [
			{ "raw_received": 1 },
			{ "notices": ["hands-leave", "from-the-future", "dark"] },
			{ "notices": ["dark"] },
		] } });
		assert_eq!(extract_notices(&snap), [CameraNotice::Dark, CameraNotice::HandsLeave]);
		assert!(extract_notices(&serde_json::json!({})).is_empty());
	}

	#[test]
	fn recording_and_the_end_of_a_replay_are_read() {
		let read = |source: serde_json::Value| extract_clip(&serde_json::json!({ "output_telemetry": { "sources": [source] } }));
		assert_eq!(read(serde_json::json!({ "recorded_ms": 0 })), (false, false));
		assert_eq!(read(serde_json::json!({ "recorded_ms": 40 })), (true, false));
		assert_eq!(read(serde_json::json!({ "finished": true })), (false, true));
		assert_eq!(stamp().len(), 15);
	}

	#[test]
	fn the_address_for_other_pcs_is_read() {
		let read = |zenoh: serde_json::Value| extract_lan(&serde_json::json!({ "output_telemetry": { "zenoh": zenoh } }));
		let open = serde_json::json!({ "lan_address": "192.168.1.20:47447" });
		assert_eq!(read(open), Some(LanView::Open("192.168.1.20:47447".into())));
		assert_eq!(read(serde_json::json!({ "lan_error": "taken" })), Some(LanView::Failed));
		assert_eq!(read(serde_json::json!({})), Some(LanView::Alone));
	}

	#[test]
	fn a_capturer_that_answers_without_moving_on_is_stuck() {
		let mut command = Command::new(std::env::current_exe().unwrap());
		let child = command.arg("--list").stdout(Stdio::null()).spawn().unwrap();
		let start = Instant::now();
		let mut mc = ManagedChild {
			id: 1,
			name: String::new(),
			profile_id: String::new(),
			bind_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
			pid: 0,
			started_at: start,
			child,
			stderr_buf: Arc::default(),
			prev_sample: None,
			zenoh_fps: 60.,
			vmc_fps: 0.,
			osc_fps: 0.,
			capture_fps: 0.,
			inference_fps: 0.,
			cpu: 0.,
			health: Health::Silent,
			seen: BTreeSet::new(),
			notices: Vec::new(),
			lan: None,
			recording: false,
			finished: false,
			heard: start,
			stamp: 0,
		};
		let snap = |at: u64| serde_json::json!({ "generated_at_ns": at });
		// まだ一度も動いていない間は、用意しているだけ。
		assert!(!mc.hear(None, start + Duration::from_secs(9)) && mc.health == Health::Silent);
		assert!(mc.hear(Some(&snap(5)), start + Duration::from_secs(10)));
		mc.health = Health::Live;
		assert!(!mc.hear(Some(&snap(5)), start + Duration::from_secs(11)) && mc.health == Health::Live);
		assert!(!mc.hear(None, start + Duration::from_secs(13)));
		assert_eq!((mc.health, mc.zenoh_fps), (Health::Stuck, 0.));
		assert!(mc.hear(Some(&snap(6)), start + Duration::from_secs(14)));
		let _ = mc.child.wait();
	}

	#[test]
	fn telemetry_sample_and_fps_delta() {
		let snap = serde_json::json!({
			"output_telemetry": {
				"zenoh": { "sent_frames": 100 },
				"vmc": { "sent_datagrams": 50 },
				"vrc_osc": { "sent_datagrams": 0 },
				"sources": [{ "raw_received": 60, "frames_emitted": 30 }]
			}
		});
		let mut a = extract_sample(&snap, Duration::ZERO).unwrap();
		let mut b = a.clone();
		a.at = Instant::now();
		b.at = a.at + Duration::from_secs(1);
		b.zenoh_frames = 160;
		b.vmc_datagrams = 110;
		b.capture_frames = 120;
		b.infer_frames = 60;
		let (zf, vf, of, cf, inf) = compute_fps(&a, &b);
		assert!((zf - 60.).abs() < 0.5);
		assert!((vf - 60.).abs() < 0.5);
		assert_eq!(of, 0.);
		assert!((cf - 60.).abs() < 0.5);
		assert!((inf - 30.).abs() < 0.5);
		let cores = std::thread::available_parallelism().unwrap().get() as u32;
		b.cpu = Duration::from_millis(250) * cores;
		assert!((cpu_share(&a, &b) - 25.).abs() < 0.1);
	}
}
