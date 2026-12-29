//! 窓の状態。操作を受け取り、設定を変え、本体への頼み事を並べる。

use crate::backend::{BackendCmd, BackendEvent, ClipInfo, DeviceItem, FormatItem, Notice};
use crate::i18n::{I18n, Msg};
use crate::icons::BrandArt;
use crate::knobs::{self, KNOBS, Section};
use crate::sky::{Calibration, Condition, FACE_STEPS, FaceWait, Health, Sky};
use crate::sound::Sound;
use crate::source::{self, CLIP_END, CLIP_REPEAT, CLIP_START, Engine, MOD, PIPE, PutAway, RUN, SaveError, Source};
use crate::theme::{AppKeyColor, ResolvedPalette, Richness, ThemePreference, detect_os_dark_mode};
use serde_json::Value as Json;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use un_motion_interfaces::CameraNotice;
use un_motion_profile_schema::profile_document::atomic_write;
use un_motion_profile_schema::{CoreProfileDocumentStore, lan_code};
use un_motion_record::exchange::Kind;
use unuit_ui::{Editor, Field, Motion};

/// 録り始めた事が、様子の知らせに出るまで待つ時間。
const RECORDING_SEEN: Duration = Duration::from_secs(3);

/// 秒数を、打ち直しやすい形で書く。
fn seconds(value: f64) -> String {
	let text = format!("{value:.1}");
	text.strip_suffix(".0").map(str::to_owned).unwrap_or(text)
}

/// 変えた後、本体へ渡すまで待つ時間。渡すと動きが少し途切れるので、続けて変える間は待つ。
const SETTLE: Duration = Duration::from_millis(600);
/// 顔が続いているかを聞く間隔。
const FACE_ASK: Duration = Duration::from_millis(120);
/// 1つ終わってから、次の顔を探し始めるまで。力を抜く間。
const FACE_RELAX: Duration = Duration::from_millis(1_000);
/// 動きが来ない時に、外へ知らせるまで待つ時間。手をかざした程度の途切れでは騒がない。
const SILENCE: Duration = Duration::from_secs(4);
/// 止まった元を、ひとりでに始め直す回数。この間にこれより多く止まったら、知らせて待つ。
const REVIVALS: usize = 3;
const REVIVAL_SPAN: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
	Home,
	Sources,
	Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pref {
	Look,
	Start,
	Tools,
	Records,
	About,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogFilter {
	All,
	Warn,
	Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
	Info,
	Warn,
	Error,
}

#[derive(Clone, Debug)]
pub struct LogEntry {
	pub time: String,
	pub level: LogLevel,
	pub text: String,
}

/// 一覧の印。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dot {
	Good,
	Off,
	Need,
}

/// 進む前にたずねること。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
	Exit,
	PutAway(usize),
	Changed(usize),
	NewCode,
}

/// 別の PC を待てているか。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LanView {
	/// 別の PC がつなぐ住所。
	Open(String),
	/// 待っているが、PC がネットワークにつながっていない。
	Alone,
	Failed,
}

/// いま録っている動き。
#[derive(Clone, Debug)]
pub struct Recording {
	pub capturer: u32,
	pub profile_id: String,
	pub path: PathBuf,
	pub since: Instant,
}

#[derive(Clone, Debug)]
pub struct CapturerView {
	pub id: u32,
	pub name: String,
	pub profile_id: String,
	pub zenoh_fps: f32,
	pub vmc_fps: f32,
	pub osc_fps: f32,
	pub capture_fps: f32,
	pub inference_fps: f32,
	/// PC 全体の CPU のうち、この入力が使っている割合。0〜100。
	pub cpu: f32,
	pub health: Health,
	/// いま推定できている所。
	pub seen: BTreeSet<String>,
	/// カメラの写り方で困っている事。大事な順。
	pub notices: Vec<CameraNotice>,
	/// 別の PC を待っている時だけ。
	pub lan: Option<LanView>,
	/// 動きを録っている。
	pub recording: bool,
	/// 1 回だけの再生が、終わりまで来た。
	pub finished: bool,
	pub age: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldId {
	Name,
	Note,
	PhoneAddress,
	AppAddress,
	AvatarKey,
	LanCode,
	ClipStart,
	ClipEnd,
	VmcTarget,
	VrcTarget,
	Ffmpeg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingToggle {
	SystemTray,
	MinimizeToTray,
	CloseToTray,
	StartMinimized,
	AutoLaunch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeOption {
	System,
	Annular,
	Midnight,
	Lunar,
}

impl ThemeOption {
	pub fn to_pref(self) -> ThemePreference {
		match self {
			Self::System => ThemePreference::System,
			Self::Annular => ThemePreference::AnnularEclipse,
			Self::Midnight => ThemePreference::MidnightSun,
			Self::Lunar => ThemePreference::LunarEclipse,
		}
	}
}

/// 動きの行き先の並び。`Source::targets` と同じ順。
pub const TARGET_KEYS: [&str; 3] = ["zenohEnabled", "vmcEnabled", "vrcOscEnabled"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
	Tab(Tab),
	SelectPref(Pref),
	SeeRecords,
	DismissNote,
	Answer(usize),
	FocusField(FieldId),
	// 「星座」
	PickSource(u32),
	LaunchProfile(usize),
	/// 前に使っていた組を始める。
	LaunchTogether,
	/// 固まった物を止めて、始め直す。
	Restart(u32),
	StopCapturer(u32),
	Calibrate(u32),
	CancelPose,
	/// 秒読みの後で、動きを録る。
	Record(u32),
	EndRecording,
	ToggleRecordAsSent,
	PickRepeat(bool),
	OpenRecordings,
	ExportClip(Kind),
	AddSource,
	EditSource(u32),
	EditTarget(u32),
	// 「動きの元」
	SelectProfile(usize),
	SelectSection(Section),
	Duplicate,
	AskPutAway,
	PutBack(usize),
	Save,
	Revert,
	PickEngine(Engine),
	ExpressionOnly,
	PickCamera(usize),
	PickSize(usize),
	PickRate(usize),
	/// シャッターの速さ。0 は「おまかせ」。
	PickShutter(usize),
	PickMic(usize),
	PickFile,
	ToggleMic,
	ToggleTarget(usize),
	ToggleLan,
	/// 合言葉を見せるか、伏せる。
	ShowCode,
	CopyCode,
	AskNewCode,
	RefreshDevices,
	PickSmooth(usize),
	PickEffort(usize),
	Knob(usize),
	KnobChoice(usize, usize),
	KnobReset(usize),
	/// つまみ。押した場所と一緒に `slide` で動かす。
	Slide(usize),
	BuildFaceModel(u32),
	/// 表情と目を合わせる。
	MatchFace(u32),
	/// 落ち着いたので、測り始める。
	BeginFace,
	/// いま待っている顔を飛ばす。
	SkipFace,
	ToggleFaceRange,
	TogglePosture,
	ToggleFaceModel,
	Snapshot(u32),
	// 「設定」
	PickTheme(ThemeOption),
	SetLocale(usize),
	ToggleSetting(SettingToggle),
	PickFfmpeg,
	SetLogFilter(LogFilter),
	ExportLogs,
	ClearLogs,
	OpenFolder,
	CheckUpdates,
}

/// `settings.toml`。以前の画面・本体と同じ名前で読み書きし、知らない項目は残す。
#[derive(Clone, Debug)]
pub struct Settings {
	raw: toml::Table,
	path: Option<PathBuf>,
	pub theme_mode: ThemePreference,
	pub richness: Richness,
	pub locale: String,
	pub system_tray_enabled: bool,
	pub minimize_to_tray: bool,
	pub close_to_tray_while_running: bool,
	pub start_minimized_to_tray: bool,
	pub auto_launch: bool,
	/// 前に一緒に動かしていた元の `id`。
	pub together: Vec<String>,
	pub ffmpeg: String,
	/// 別の PC とつなぐ合言葉。まだ無ければ空。
	pub lan_code: String,
	pub pose_delay: Duration,
	/// 動きを録る時、送る通りの動きにする。
	pub record_as_sent: bool,
	pub window_pos: Option<(i32, i32)>,
	pub window_size: Option<(u32, u32)>,
}

impl Settings {
	fn read(raw: toml::Table, path: Option<PathBuf>) -> Self {
		let text = |keys: &[&str]| {
			keys.iter()
				.find_map(|k| raw.get(*k)?.as_str().map(str::to_string))
				.unwrap_or_default()
		};
		let flag = |key: &str, default: bool| raw.get(key).and_then(toml::Value::as_bool).unwrap_or(default);
		let number = |key: &str| raw.get(key).and_then(toml::Value::as_integer);
		Self {
			theme_mode: ThemePreference::from_stored(Some(text(&["themeMode"])).filter(|t| !t.is_empty()).as_deref()),
			richness: Richness::from_key(&text(&["uiRichness"])).unwrap_or(Richness::UnRich),
			// この窓の試作版は、言語と FFmpeg を別の名前で書いていた。
			locale: text(&["locale", "uiLocale"]),
			system_tray_enabled: flag("systemTrayEnabled", false),
			minimize_to_tray: flag("minimizeToTray", true),
			close_to_tray_while_running: flag("closeToTrayWhileRunning", true),
			start_minimized_to_tray: flag("startMinimizedToTray", false),
			together: raw
				.get("startTogetherProfileIds")
				.and_then(toml::Value::as_array)
				.into_iter()
				.flatten()
				.filter_map(|v| v.as_str().map(str::to_string))
				.collect(),
			auto_launch: flag("autoLaunchSelectedOnStartup", false),
			ffmpeg: Some(text(&["externalToolsFfmpegPath", "ffmpegPath"]))
				.filter(|path| !path.is_empty())
				.or_else(|| {
					let tools = raw.get("desktop")?.get("external_tools")?;
					Some(tools.get("ffmpeg_path")?.as_str()?.to_string())
				})
				.unwrap_or_default(),
			lan_code: lan_code::parse(&text(&["lanCode"])).unwrap_or_default(),
			pose_delay: Duration::from_secs(number("calibrationStartDelaySeconds").unwrap_or(3).clamp(1, 30) as u64),
			record_as_sent: flag("recordAsSent", true),
			window_pos: number("windowX").zip(number("windowY")).map(|(x, y)| (x as i32, y as i32)),
			window_size: number("windowW")
				.zip(number("windowH"))
				.map(|(w, h)| (w.max(0) as u32, h.max(0) as u32)),
			raw,
			path,
		}
	}

	/// 読めないファイルなら、既定で動かしつつ、上書きはしない。
	fn load(path: PathBuf) -> (Self, Option<String>) {
		match std::fs::read_to_string(&path) {
			Ok(text) => match text.trim_start_matches('\u{feff}').parse() {
				Ok(raw) => (Self::read(raw, Some(path)), None),
				Err(error) => (Self::read(toml::Table::new(), None), Some(format!("{}: {error}", path.display()))),
			},
			Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Self::read(toml::Table::new(), Some(path)), None),
			Err(error) => (Self::read(toml::Table::new(), None), Some(format!("{}: {error}", path.display()))),
		}
	}

	fn save(&mut self) -> Result<(), String> {
		let Some(path) = &self.path else { return Ok(()) };
		let mut put = |key: &str, value: toml::Value| {
			self.raw.insert(key.into(), value);
		};
		put("themeMode", self.theme_mode.as_key().into());
		put("locale", self.locale.as_str().into());
		put("systemTrayEnabled", self.system_tray_enabled.into());
		put("minimizeToTray", self.minimize_to_tray.into());
		put("closeToTrayWhileRunning", self.close_to_tray_while_running.into());
		put("startMinimizedToTray", self.start_minimized_to_tray.into());
		put("startTogetherProfileIds", self.together.clone().into());
		put("autoLaunchSelectedOnStartup", self.auto_launch.into());
		put("recordAsSent", self.record_as_sent.into());
		for (key, value) in [
			("windowX", self.window_pos.map(|p| i64::from(p.0))),
			("windowY", self.window_pos.map(|p| i64::from(p.1))),
			("windowW", self.window_size.map(|s| i64::from(s.0))),
			("windowH", self.window_size.map(|s| i64::from(s.1))),
		] {
			if let Some(value) = value {
				put(key, value.into());
			}
		}
		self.raw.remove("uiLocale");
		self.raw.remove("ffmpegPath");
		if let Some(tools) = self
			.raw
			.get_mut("desktop")
			.and_then(|d| d.get_mut("external_tools")?.as_table_mut())
		{
			tools.remove("ffmpeg_path");
		}
		if !self.lan_code.is_empty() {
			self.raw.insert("lanCode".into(), self.lan_code.as_str().into());
		}
		if self.ffmpeg.is_empty() {
			self.raw.remove("externalToolsFfmpegPath");
		} else {
			self.raw.insert("externalToolsFfmpegPath".into(), self.ffmpeg.as_str().into());
		}
		let text = toml::to_string_pretty(&self.raw).map_err(|e| e.to_string())?;
		if let Some(dir) = path.parent() {
			std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
		}
		atomic_write(path, text.as_bytes()).map_err(|e| format!("{e:#}"))
	}
}

pub struct AppState {
	pub version: &'static str,
	pub tab: Tab,
	pub pref: Pref,
	pub section: Section,
	pub settings: Settings,
	pub os_dark: Option<bool>,
	pub has_ja_font: bool,
	pub i18n: I18n,
	pub brand: Option<BrandArt>,
	pub dir: PathBuf,
	pub profiles: Vec<Source>,
	pub selected_profile: usize,
	pub away: Vec<PutAway>,
	pub capturers: Vec<CapturerView>,
	pub sky: Sky,
	pub cameras: Vec<DeviceItem>,
	/// カメラごとの、出せる大きさと速さ。
	pub formats: BTreeMap<String, Vec<FormatItem>>,
	/// カメラごとの、選べるシャッターの速さの両端。
	pub shutters: BTreeMap<String, (i32, i32)>,
	pub mics: Vec<String>,
	pub logs: Vec<LogEntry>,
	pub log_filter: LogFilter,
	pub ask: Option<Ask>,
	/// 窓を閉じてよい。
	pub exit_now: bool,
	pub active_field: Option<(FieldId, Field)>,
	pub hovered: Option<Action>,
	pub pressed: Option<Action>,
	/// キーボードで選んでいる操作。
	pub focused: Option<Action>,
	pub tab_scroll: [f32; 3],
	pub list_scroll: [f32; 3],
	pub status_banner: Option<String>,
	banner_seen: Option<(String, Instant)>,
	/// ひとりでに止まった元の `id` と知らせ。見て閉じるか、始め直すまで残す。
	stopped: Vec<(String, String)>,
	/// ひとりでに始め直した時刻。
	revived: BTreeMap<String, Vec<Instant>>,
	/// いま動かしているつもりの元の `id`。
	wanted: Vec<String>,
	/// 動いている本体が、いま使っている設定。
	live: BTreeMap<String, Json>,
	/// 書きかけを本体へ渡す時刻。つまみを動かしている間は渡さない。
	try_at: Option<Instant>,
	/// 動きが来なくなった元と、その時刻。知らせたら `None`。
	quiet: BTreeMap<u32, Option<Instant>>,
	/// 窓を見ていない時に、外へ出す知らせ。
	pub alarm: Option<String>,
	/// これから鳴らす合図。
	pub sound: Option<Sound>,
	/// 秒読みで、最後に鳴らした残り秒数。
	counted: u64,
	pub pending_cmds: Vec<BackendCmd>,
	pub code_shown: bool,
	pub recording: Option<Recording>,
	/// 録った動きの様子。読めなかった物は `None`。
	pub clips: HashMap<String, Option<ClipInfo>>,
	/// クリップボードへ写す文字。
	pub to_copy: Option<String>,
	pub preview_mode: bool,
}

pub fn app_config_dir() -> PathBuf {
	if let Some(dir) = std::env::var_os("UN_MOTION_CONFIG_DIR").filter(|d| !d.is_empty()) {
		return PathBuf::from(dir);
	}
	#[cfg(windows)]
	if let Some(appdata) = std::env::var_os("APPDATA") {
		return PathBuf::from(appdata).join("UN Motion");
	}
	#[cfg(not(windows))]
	if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()) {
		return dir.join("un-motion");
	}
	PathBuf::from(".")
}

impl AppState {
	pub fn live(has_ja_font: bool) -> Self {
		let dir = app_config_dir();
		let (settings, settings_error) = Settings::load(dir.join("settings.toml"));
		let mut s = Self::build(dir, settings, has_ja_font, detect_os_dark_mode());
		if let Some(error) = settings_error {
			s.log(LogLevel::Error, error);
			s.say(Msg::NoteReadFailed);
		}
		match s.store().load() {
			Ok(doc) => {
				let selected = doc.selected_profile_id.clone();
				let empty = matches!(&doc.profiles[..], [only] if source::is_placeholder(only)) && !s.store().conf_path().exists();
				s.profiles = source::sources_of(doc);
				s.selected_profile = s.profiles.iter().position(|p| p.id == selected).unwrap_or(0);
				if empty {
					// 初めて開いた時は、カメラ1つから始められるようにしておく。
					s.profiles = vec![Source::sample(s.i18n.tr(Msg::EngineCamera))];
				}
			}
			Err(error) => {
				s.log(LogLevel::Error, format!("{error:#}"));
				s.say(Msg::NoteReadFailed);
			}
		}
		s.away = source::list_away(&s.store());
		s.log(
			LogLevel::Info,
			format!("Loaded {} source(s) from {}", s.profiles.len(), s.dir.display()),
		);
		for error in s.i18n.user_dir_errors.clone() {
			s.log(LogLevel::Warn, error);
		}
		if s.settings.auto_launch && s.profiles.get(s.selected_profile).is_some_and(|p| !p.is_new()) {
			s.apply(Action::LaunchTogether);
		}
		s
	}

	fn build(dir: PathBuf, settings: Settings, has_ja_font: bool, os_dark: Option<bool>) -> Self {
		let i18n = I18n::new(if settings.locale.is_empty() { "system" } else { &settings.locale }, has_ja_font);
		Self {
			version: env!("CARGO_PKG_VERSION"),
			tab: Tab::Home,
			pref: Pref::Look,
			section: Section::Input,
			settings,
			os_dark,
			has_ja_font,
			i18n,
			brand: BrandArt::load(),
			dir,
			profiles: Vec::new(),
			selected_profile: 0,
			away: Vec::new(),
			capturers: Vec::new(),
			sky: Sky::default(),
			cameras: Vec::new(),
			formats: BTreeMap::new(),
			shutters: BTreeMap::new(),
			mics: Vec::new(),
			logs: Vec::new(),
			log_filter: LogFilter::All,
			ask: None,
			exit_now: false,
			active_field: None,
			hovered: None,
			pressed: None,
			focused: None,
			tab_scroll: [0.; 3],
			list_scroll: [0.; 3],
			status_banner: None,
			banner_seen: None,
			stopped: Vec::new(),
			revived: BTreeMap::new(),
			wanted: Vec::new(),
			live: BTreeMap::new(),
			try_at: None,
			quiet: BTreeMap::new(),
			alarm: None,
			sound: None,
			counted: 0,
			pending_cmds: Vec::new(),
			code_shown: false,
			recording: None,
			clips: HashMap::new(),
			to_copy: None,
			preview_mode: false,
		}
	}

	/// 見本。画像にして確かめる時と、検査で使う。ファイルには触れない。
	pub fn preview_sample(tab: Tab, theme: ThemePreference, locale: &str) -> Self {
		let mut settings = Settings::read(toml::Table::new(), None);
		settings.theme_mode = theme;
		settings.locale = locale.into();
		let mut s = Self::build(PathBuf::from("%APPDATA%\\UN Motion"), settings, true, Some(true));
		let make = |id: &str, name: &str, engine| {
			let mut p = Source::create(id.into(), name);
			p.set_engine(engine);
			Source::from_saved(p.profile().expect("a sample is valid"))
		};
		let ja = s.i18n.is_japanese();
		s.profiles = vec![
			make("desk", if ja { "机のカメラ" } else { "Desk camera" }, Engine::Camera),
			make("phone", "iPhone", Engine::Phone),
			make("voice", if ja { "マイク" } else { "Microphone" }, Engine::Mic),
		];
		s.cameras = vec![DeviceItem {
			id: "dshow0".into(),
			label: "Web Camera".into(),
		}];
		let format = |width, height, fps| FormatItem {
			width,
			height,
			fps,
			pixel: "MJPG".into(),
		};
		s.formats.insert(
			"dshow0".into(),
			vec![
				format(640, 480, 30),
				format(640, 480, 60),
				format(640, 480, 90),
				format(1280, 720, 30),
				format(1280, 720, 60),
			],
		);
		s.shutters.insert("dshow0".into(), (-13, 0));
		s.mics = vec!["Studio Mic".into()];
		let view = |i: usize, seen: &[&str]| CapturerView {
			id: i as u32 + 1,
			name: s.profiles[i].name(),
			profile_id: s.profiles[i].id.clone(),
			zenoh_fps: 60.,
			vmc_fps: 0.,
			osc_fps: 0.,
			capture_fps: 60.,
			inference_fps: 60.,
			cpu: 8.,
			health: Health::Live,
			seen: seen.iter().map(|p| p.to_string()).collect(),
			notices: Vec::new(),
			lan: Some(LanView::Open("192.168.1.20:47447".into())),
			recording: false,
			finished: false,
			age: Duration::from_secs(6138),
		};
		s.capturers = vec![
			view(0, &["Head", "Face", "Eyes", "LeftArm", "RightArm", "LeftHand", "RightHand"]),
			view(1, &["Head", "Face", "Eyes"]),
		];
		s.tab = tab;
		s.preview_mode = true;
		s.log(LogLevel::Info, "[capturer#1] DirectShow opened Web Camera (640x480 @ 60fps)".into());
		s.log(LogLevel::Warn, "[capturer#1] Left wrist briefly occluded".into());
		s
	}

	/// 見本の「星座」。`count` は動いている元の数。
	pub fn show_sample(&mut self, count: usize) {
		use crate::sky::{Face, Figure, Head};
		self.capturers.truncate(count);
		let hand = |x: f32, y: f32| {
			let mut points = vec![[x, y]];
			for finger in 0..5 {
				let lean = (finger as f32 - 2.) * 0.09;
				points.extend((1..5).map(|k| [x + lean * (0.5 + k as f32 * 0.35), y - 0.1 - k as f32 * 0.075]));
			}
			points
		};
		let figure = Figure {
			sequence: 1,
			head: Some(Head {
				center: [0., -0.7],
				width: 0.42,
				roll: 0.08,
				yaw: 0.1,
				pitch: 0.,
			}),
			face: Some(Face {
				eyes: [1., 1.],
				brow: 0.1,
				smile: 0.7,
				mouth: 0.,
			}),
			arms: [
				Some([[-0.5, 0.], [-0.86, 0.6], [-0.8, 0.02]]),
				Some([[0.5, 0.], [0.88, 0.62], [0.98, 0.06]]),
			],
			hands: [Some(hand(-0.8, 0.02)), Some(hand(0.98, 0.06))],
			voice: None,
			sign: None,
		};
		let figures = self.capturers.iter().map(|c| (c.id, Some(figure.clone()))).collect();
		self.sky.receive(figures, Instant::now());
		self.sky.keep_only(&self.capturers);
	}

	pub fn store(&self) -> CoreProfileDocumentStore {
		CoreProfileDocumentStore::from_user_dir(&self.dir)
	}

	pub fn palette(&self) -> ResolvedPalette {
		ResolvedPalette::build(
			self.settings.theme_mode.resolve(self.os_dark),
			AppKeyColor::UN_MOTION,
			self.settings.richness,
		)
	}

	pub fn tr(&self, msg: Msg) -> &str {
		self.i18n.tr(msg)
	}

	pub fn copy_failed(&mut self) {
		self.say(Msg::NoteCopyFailed);
	}

	fn say(&mut self, msg: Msg) {
		self.status_banner = Some(self.tr(msg).to_string());
	}

	pub fn log(&mut self, level: LogLevel, text: String) {
		self.logs.push(LogEntry {
			time: crate::backend::now_hms(),
			level,
			text,
		});
	}

	pub fn tab_index(tab: Tab) -> usize {
		match tab {
			Tab::Home => 0,
			Tab::Sources => 1,
			Tab::Settings => 2,
		}
	}

	pub fn current_scroll(&self) -> f32 {
		self.tab_scroll[Self::tab_index(self.tab)]
	}

	pub fn set_current_scroll(&mut self, value: f32) {
		self.tab_scroll[Self::tab_index(self.tab)] = value;
	}

	pub fn current_profile(&self) -> Option<&Source> {
		self.profiles.get(self.selected_profile)
	}

	pub fn profile_of(&self, c: &CapturerView) -> Option<&Source> {
		self.profiles.iter().find(|p| p.id == c.profile_id)
	}

	/// その元が動いていれば、その本体。
	pub fn running(&self, index: usize) -> Option<&CapturerView> {
		let id = &self.profiles.get(index)?.id;
		self.capturers.iter().find(|c| c.profile_id == *id)
	}

	pub fn unsaved(&self) -> usize {
		if self.preview_mode {
			0
		} else {
			self.profiles.iter().filter(|p| p.unsaved()).count()
		}
	}

	/// 使うカメラ。指定がなければ、本体と同じ先頭の1台。
	pub fn camera_id<'a>(&self, p: &'a Source) -> &'a str {
		match p.text(&[RUN, "device"]) {
			"" => "dshow0",
			id => id,
		}
	}

	/// そのカメラで出せる大きさ。分からない時は、よくある物。
	pub fn sizes(&self, p: &Source) -> Vec<(u32, u32)> {
		let mut sizes: Vec<_> = self
			.formats
			.get(self.camera_id(p))
			.into_iter()
			.flatten()
			.map(|f| (f.width, f.height))
			.filter(|s| s.0 >= 320 && s.0 <= 1920)
			.collect();
		if sizes.is_empty() {
			sizes = vec![(640, 480), (1280, 720), (1920, 1080)];
		}
		sizes.sort_unstable();
		sizes.dedup();
		// 推定には小さい方が向く。多すぎる時は、小さい方から出す。
		sizes.truncate(8);
		if let Some(now) = size_of(p).filter(|now| !sizes.contains(now)) {
			sizes.push(now);
		}
		sizes
	}

	/// いまの大きさで出せる速さ。
	/// カメラに頼めるシャッターの速さ。手の動きを止めるのに意味のある所だけ。
	pub fn shutter_choices(&self, p: &Source) -> Vec<i32> {
		let now = p.number(&[RUN, "cameraExposure"]).map(|n| n as i32);
		match self.shutters.get(self.camera_id(p)) {
			Some((min, max)) => (-9..=-6).rev().filter(|v| (min..=max).contains(&v) || Some(*v) == now).collect(),
			// 分からない時も、選んだ物は見せて、やめられるようにする。
			None => now.into_iter().collect(),
		}
	}

	/// 写り方の困り事に、できる事を添えた文。
	pub fn camera_advice(&self, c: &CapturerView, notice: CameraNotice) -> String {
		let shutter = self
			.profile_of(c)
			.map(|p| (p.number(&[RUN, "cameraExposure"]), !self.shutter_choices(p).is_empty()));
		let (what, next) = match notice {
			CameraNotice::Dark => (
				Msg::CameraDark,
				matches!(shutter, Some((Some(_), _))).then_some(Msg::CameraDarkShutter),
			),
			CameraNotice::Slow => (Msg::CameraSlow, None),
			CameraNotice::Blurred => (
				Msg::CameraBlurred,
				matches!(shutter, Some((_, true))).then_some(Msg::CameraBlurredShutter),
			),
			CameraNotice::HandsLeave => (Msg::CameraHandsLeave, None),
		};
		let mut text = self.i18n.tr(what).to_string();
		if let Some(next) = next {
			if !text.ends_with('。') {
				text.push(' ');
			}
			text.push_str(self.i18n.tr(next));
		}
		text
	}

	pub fn rates(&self, p: &Source) -> Vec<u32> {
		let size = size_of(p).unwrap_or((1280, 720));
		let mut rates: Vec<_> = self
			.formats
			.get(self.camera_id(p))
			.into_iter()
			.flatten()
			.filter(|f| (f.width, f.height) == size && f.fps >= 15)
			.map(|f| f.fps)
			.collect();
		if rates.is_empty() {
			rates = vec![30, 60];
		}
		if let Some(now) = p.number(&[PIPE, "inputFps"]) {
			rates.push(now as u32);
		}
		rates.sort_unstable();
		rates.dedup();
		rates
	}

	pub fn source_state(&self, index: usize) -> (Dot, String) {
		let say = |dot, msg| (dot, self.tr(msg).to_string());
		let Some(p) = self.profiles.get(index) else {
			return say(Dot::Off, Msg::SourceIdle);
		};
		if p.dirty() && !self.preview_mode {
			return say(Dot::Need, Msg::SourceUnsaved);
		}
		match self.running(index).map(|c| self.condition(c)) {
			Some(Condition::NoSignal) => say(Dot::Need, Msg::StateNoSignal),
			Some(Condition::NoTarget) => say(Dot::Need, Msg::StateNoTarget),
			Some(Condition::Preparing) => say(Dot::Good, Msg::StatePreparing),
			Some(_) => say(Dot::Good, Msg::SourceRunning),
			None if p.engine() == Engine::File && p.text(&[PIPE, "inputPath"]).is_empty() => say(Dot::Need, Msg::FileNone),
			None => say(Dot::Off, Msg::SourceIdle),
		}
	}

	pub fn sources_heading(&self) -> (String, String) {
		let t = &self.i18n;
		let count = |msg, n: usize| t.format(msg, &[("count", &n.to_string())]);
		if self.profiles.is_empty() {
			return (t.tr(Msg::SourcesNone).into(), t.tr(Msg::SkyHint).into());
		}
		if self.unsaved() > 0 {
			return (count(Msg::SourcesUnsaved, self.unsaved()), t.tr(Msg::SourcesUnsavedSub).into());
		}
		let sub = if self.capturers.is_empty() {
			t.tr(Msg::SourcesSub).to_string()
		} else {
			count(Msg::SourcesSubLive, self.capturers.len())
		};
		(count(Msg::SourcesTitle, self.profiles.len()), sub)
	}

	/// 片付けた物のうち、いま一覧にいない物。
	pub fn can_put_back(&self) -> Vec<&PutAway> {
		self.away.iter().filter(|a| self.profiles.iter().all(|p| p.id != a.id)).collect()
	}

	// ───────── 入力欄 ─────────

	pub fn field_value(&self, id: FieldId) -> String {
		if let Some((active, field)) = &self.active_field
			&& *active == id
		{
			return field.display().text.into_owned();
		}
		if id == FieldId::Ffmpeg {
			return self.settings.ffmpeg.clone();
		}
		let Some(p) = self.current_profile() else { return String::new() };
		// 書かれていない時は、本体が使う値を見せる。
		let or = |path: &[&str], default: &str| Some(p.text(path)).filter(|t| !t.is_empty()).unwrap_or(default).to_string();
		match id {
			FieldId::Name => p.name(),
			FieldId::Note => p.text(&["note"]).to_string(),
			FieldId::PhoneAddress => or(&[RUN, "ifacialmocapReceiveListenAddr"], "0.0.0.0:49983"),
			FieldId::AppAddress => or(&[RUN, "vmcReceiveListenAddr"], "0.0.0.0:39539"),
			FieldId::AvatarKey => or(&[RUN, "zenohKeyExpr"], "un-motion/frame"),
			// 今の合言葉は、別に伏せて見せる。ここは打ち込むだけの欄。
			FieldId::LanCode => String::new(),
			FieldId::ClipStart => seconds(p.number(&CLIP_START).unwrap_or(0.)),
			FieldId::ClipEnd => {
				let whole = self.clips.get(p.text(&[PIPE, "inputPath"])).copied().flatten().map(|c| c.seconds);
				p.number(&CLIP_END).or(whole).map(seconds).unwrap_or_default()
			}
			FieldId::VmcTarget => or(&[RUN, "vmcTargetAddr"], "127.0.0.1:39539"),
			FieldId::VrcTarget => or(&[RUN, "vrcOscTargetAddr"], "127.0.0.1:9000"),
			FieldId::Ffmpeg => String::new(),
		}
	}

	pub fn commit_active_field(&mut self) {
		let Some((id, field)) = self.active_field.take() else { return };
		let text = field.display().text.trim().to_string();
		if text == self.field_value(id) {
			return;
		}
		let path: &[&str] = match id {
			FieldId::Ffmpeg => {
				self.settings.ffmpeg = text;
				self.save_settings();
				return;
			}
			FieldId::Name => &["name"],
			FieldId::Note => &["note"],
			FieldId::PhoneAddress => &[RUN, "ifacialmocapReceiveListenAddr"],
			FieldId::AppAddress => &[RUN, "vmcReceiveListenAddr"],
			FieldId::AvatarKey => &[RUN, "zenohKeyExpr"],
			FieldId::LanCode => {
				return match lan_code::parse(&text) {
					Some(code) => self.use_code(code, Msg::NoteCodeUsed),
					None => self.say(Msg::NoteBadCode),
				};
			}
			FieldId::ClipStart | FieldId::ClipEnd => return self.set_clip_range(id == FieldId::ClipStart, &text),
			FieldId::VmcTarget => &[RUN, "vmcTargetAddr"],
			FieldId::VrcTarget => &[RUN, "vrcOscTargetAddr"],
		};
		match id {
			FieldId::Name | FieldId::AvatarKey if text.is_empty() => {}
			// 読めない書き方のまま保存すると、本体が動かなくなる。
			FieldId::PhoneAddress | FieldId::AppAddress | FieldId::VmcTarget | FieldId::VrcTarget
				if text.parse::<std::net::SocketAddr>().is_err() =>
			{
				self.say(Msg::NoteBadAddress);
			}
			_ => self.edit(|p| p.set(path, text)),
		}
	}

	/// 録った動きの、使う所の端を決める。空にすれば、端まで使う。
	fn set_clip_range(&mut self, start: bool, text: &str) {
		let Some(p) = self.current_profile() else { return };
		let whole = self.clips.get(p.text(&[PIPE, "inputPath"])).copied().flatten().map(|c| c.seconds);
		let value = match text {
			"" => None,
			text => match text.replace(',', ".").parse::<f64>() {
				Ok(v) if v.is_finite() && v >= 0. => Some(v),
				_ => return self.say(Msg::NoteBadRange),
			},
		};
		let from = if start { value } else { p.number(&CLIP_START) }.unwrap_or(0.);
		let to = if start { p.number(&CLIP_END) } else { value }.or(whole).unwrap_or(f64::MAX);
		if from >= to.min(whole.unwrap_or(f64::MAX)) {
			return self.say(Msg::NoteBadRange);
		}
		let path = if start { CLIP_START } else { CLIP_END };
		self.edit(|p| match value {
			Some(value) => p.set(&path, value),
			None => p.remove(&path),
		});
	}

	/// 使うと決めた所だけを書く。
	fn export_clip(&mut self, from: PathBuf, to: PathBuf) {
		let Some(p) = self.current_profile() else { return };
		let time = |path: &[&str]| p.number(path).map(|v| (v * 1e9) as u64);
		let part = (time(&CLIP_START).unwrap_or(0), time(&CLIP_END));
		self.pending_cmds.push(BackendCmd::ExportClip { from, part, to });
		self.say(Msg::NoteExporting);
	}

	/// 片付けた物や、まとめて始める組が覚えている名前も避ける。
	fn free_id(&self, base: &str) -> String {
		let taken = |id: &str| {
			self.profiles.iter().any(|p| p.id == id)
				|| self.away.iter().any(|a| a.id == id)
				|| self.settings.together.iter().any(|t| t == id)
		};
		source::free_id(taken, base)
	}

	/// 録り終えた動きを、新しい入力にする。届け先は、動かしていた入力から引き継ぐ。
	fn keep_recording(&mut self) {
		let Some(done) = self.recording.take() else { return };
		if matches!(self.sky.calibration, Some(Calibration::Record(_))) {
			self.sky.calibration = None;
		}
		let Some(from) = self.profiles.iter().find(|p| p.id == done.profile_id) else {
			return;
		};
		let name = self.i18n.format(Msg::RecordName, &[("name", &from.name())]);
		let mut new = from.duplicate(self.free_id("recording"), &name);
		new.set_engine(Engine::File);
		new.set_file(&done.path.display().to_string());
		if new.plays_as_sent() {
			new.play_as_is();
		}
		self.profiles.push(new);
		let index = self.profiles.len() - 1;
		(self.tab, self.section) = (Tab::Sources, Section::Input);
		self.select(index);
		self.sound = Some(Sound::Done);
		if self.save_profile(index, false) {
			self.say(Msg::NoteRecorded);
		}
	}

	/// まだ合言葉が無ければ、作って残す。
	fn make_code(&mut self) {
		if !self.settings.lan_code.is_empty() {
			return;
		}
		match lan_code::generate() {
			Ok(code) => {
				self.keep_code(code);
			}
			Err(reason) => {
				self.log(LogLevel::Error, reason);
				self.say(Msg::NoteCodeFailed);
			}
		}
	}

	/// 本体はファイルから合言葉を読む。残せなければ、替えなかったことにする。
	fn keep_code(&mut self, code: String) -> bool {
		let old = std::mem::replace(&mut self.settings.lan_code, code);
		let kept = if self.settings.path.is_none() && !self.preview_mode {
			self.say(Msg::NoteSaveFailed);
			false
		} else {
			self.save_settings()
		};
		if !kept {
			self.settings.lan_code = old;
		}
		kept
	}

	/// 合言葉を替え、別の PC へ送っている入力にすぐ伝える。
	fn use_code(&mut self, code: String, note: Msg) {
		if code == self.settings.lan_code {
			return;
		}
		if !self.keep_code(code) {
			return;
		}
		self.code_shown = false;
		self.say(note);
		for i in 0..self.profiles.len() {
			if self.running(i).is_some()
				&& self.profiles[i].sends_far()
				&& let Ok(profile) = self.profiles[i].profile()
			{
				self.pending_cmds.push(BackendCmd::TryProfile(Box::new(profile)));
			}
		}
	}

	pub fn focus_field(&mut self, id: FieldId) {
		if self.active_field.as_ref().is_some_and(|(current, _)| *current == id) {
			return;
		}
		self.commit_active_field();
		if let Ok(mut editor) = Editor::new(self.field_value(id)) {
			editor.key(unuit_ui::Key::Move(Motion::End), false);
			self.active_field = Some((id, Field::new(editor, 1024)));
		}
	}

	fn edit(&mut self, change: impl FnOnce(&mut Source)) {
		if let Some(p) = self.profiles.get_mut(self.selected_profile) {
			change(p);
			self.try_at = None;
		}
	}

	pub fn slide(&mut self, knob: usize, at: f32) {
		self.edit(|p| KNOBS[knob].slide_to(p, f64::from(at)));
	}

	pub fn nudge(&mut self, knob: usize, steps: f64) {
		self.edit(|p| KNOBS[knob].nudge(p, steps));
	}

	// ───────── 知らせ ─────────

	pub fn handle_backend_event(&mut self, event: BackendEvent) {
		match event {
			BackendEvent::CapturersUpdated(list) => {
				self.capturers = list;
				self.sky.keep_only(&self.capturers);
				self.watch_clips(Instant::now());
				self.watch_silence(Instant::now());
			}
			BackendEvent::Figures(figures) => self.sky.receive(figures, Instant::now()),
			BackendEvent::LogsAppended(entries) => {
				self.logs.extend(entries);
				let extra = self.logs.len().saturating_sub(2000);
				self.logs.drain(..extra);
			}
			BackendEvent::Notice(notice) => self.hear(notice),
			BackendEvent::DevicesUpdated { cameras, mics } => {
				(self.cameras, self.mics) = (cameras, mics);
				self.want_formats();
			}
			BackendEvent::Shutter(id, range) => {
				match range {
					Some(range) => self.shutters.insert(id, range),
					None => self.shutters.remove(&id),
				};
			}
			BackendEvent::Clip(path, info) => {
				self.clips.insert(path, info);
			}
			BackendEvent::Formats(id, list) => {
				self.formats.insert(id, list);
			}
			BackendEvent::ProfileReloadNeeded(id) => {
				if let Ok(disk) = source::read_one(&self.store(), &id)
					&& let Some(p) = self.profiles.iter_mut().find(|p| p.id == id)
				{
					// 本体は、測った結果を入れて保存してある方を使い始めた。書きかけがあれば、渡し直す。
					p.rebase(disk);
					if self.live.contains_key(&id)
						&& let Some(motion) = p.saved_motion()
					{
						self.live.insert(id, motion);
					}
				}
			}
		}
	}

	/// 使っている途中で止まった元を始め直す。続けて止まる時は、しない。
	fn revive(&mut self, id: &str, now: Instant) -> bool {
		let Some(p) = self.profiles.iter().find(|p| p.id == id) else {
			return false;
		};
		let tries = self.revived.entry(id.to_owned()).or_default();
		tries.retain(|at| now.duration_since(*at) < REVIVAL_SPAN);
		if !self.wanted.iter().any(|w| w == id) || tries.len() >= REVIVALS {
			return false;
		}
		tries.push(now);
		// 本体は保存してある設定で始まる。書きかけは、動き出してから渡し直す。
		if let Some(motion) = p.saved_motion() {
			self.live.insert(id.to_owned(), motion);
		}
		self.pending_cmds.push(BackendCmd::LaunchCapturer {
			profile_id: id.to_owned(),
			profile_name: p.name(),
		});
		self.status_banner = Some(self.i18n.format(Msg::NoteRevived, &[("name", &p.name())]));
		true
	}

	fn hear(&mut self, notice: Notice) {
		if let Notice::StoppedItself(id, _) = &notice
			&& self.revive(id, Instant::now())
		{
			return;
		}
		let tr = |m| self.i18n.tr(m).to_string();
		let path = |m, p: &Path| self.i18n.format(m, &[("path", &p.display().to_string())]);
		if let Notice::LaunchFailed(id, name) | Notice::StoppedItself(id, name) = &notice {
			let failed = matches!(notice, Notice::LaunchFailed(..));
			let msg = if failed { Msg::NoteLaunchFailed } else { Msg::NoteStoppedItself };
			let text = self.i18n.format(msg, &[("name", name)]);
			self.wanted.retain(|w| w != id);
			self.stopped.retain(|(s, _)| s != id);
			self.stopped.push((id.clone(), text.clone()));
			self.alarm = Some(text);
			return;
		}
		match &notice {
			Notice::RecordingBegun(id, path) => return self.recording_begun(*id, path.clone()),
			Notice::RecordingEnded(id) => {
				if self.recording.as_ref().is_some_and(|r| r.capturer == *id) {
					self.keep_recording();
				}
				return;
			}
			_ => {}
		}
		if let Notice::FaceStep(id, step, held) = notice {
			return self.face_step_told(id, step, held);
		}
		self.status_banner = Some(match &notice {
			Notice::LaunchFailed(..) | Notice::StoppedItself(..) | Notice::FaceStep(..) => return,
			Notice::RecordingBegun(..) | Notice::RecordingEnded(_) => return,
			Notice::FaceRange(_, false) => tr(Msg::NoteRangeFailed),
			Notice::FaceRange(id, true) => {
				let missed = self.unread_face_parts(*id);
				if missed.is_empty() {
					tr(Msg::NoteRangeDone)
				} else {
					let names: Vec<_> = missed.into_iter().map(tr).collect();
					let names = names.join(self.i18n.tr(Msg::NameJoin));
					self.i18n.format(Msg::NoteRangePart, &[("names", &names)])
				}
			}
			Notice::Calibrated(_, ok) => tr(if *ok { Msg::NotePoseDone } else { Msg::NotePoseFailed }),
			Notice::FaceModel(ok) => tr(if *ok { Msg::NoteFaceDone } else { Msg::NoteFaceFailed }),
			Notice::Snapshot(Some(p)) | Notice::LogsSaved(Some(p)) | Notice::ClipExported(Some(p)) => path(Msg::NoteSavedTo, p),
			Notice::Snapshot(None) | Notice::LogsSaved(None) | Notice::ClipExported(None) => tr(Msg::NoteSaveFailed),
			Notice::SyncFailed => tr(Msg::NoteSyncFailed),
			Notice::UnpmMissing => tr(Msg::NoteUnpmMissing),
		});
		if let Notice::Calibrated(id, ok) | Notice::FaceRange(id, ok) = notice
			&& self.sky.calibration.is_some_and(|c| c.id() == id && c.countdown().is_none())
		{
			self.sky.calibration = None;
			self.sound = Some(if ok { Sound::Done } else { Sound::Failed });
		}
	}

	fn recording_begun(&mut self, id: u32, path: Option<PathBuf>) {
		let running = self.capturers.iter().find(|c| c.id == id).map(|c| c.profile_id.clone());
		let (Some(path), Some(profile_id)) = (path, running) else {
			self.sky.calibration = None;
			self.sound = Some(Sound::Failed);
			return self.say(Msg::NoteRecordFailed);
		};
		self.recording = Some(Recording {
			capturer: id,
			profile_id,
			path,
			since: Instant::now(),
		});
	}

	/// 頼んだ顔が続いたら次へ進む。途中でやめた後に届いた返事は、使わない。
	fn face_step_told(&mut self, id: u32, step: usize, held: Option<f32>) {
		if self.sky.calibration != Some(Calibration::Face(id, step)) {
			return;
		}
		let Some(held) = held else {
			self.sky.calibration = None;
			self.sound = Some(Sound::Failed);
			self.status_banner = Some(self.tr(Msg::NoteRangeFailed).to_string());
			return;
		};
		if held >= 1. {
			self.next_face(id, step + 1);
		} else if let Some(wait) = &mut self.sky.face {
			wait.held = held;
			wait.ask = Some(Instant::now() + FACE_ASK);
		}
	}

	fn next_face(&mut self, id: u32, step: usize) {
		let now = Instant::now();
		self.sky.calibration = Some(Calibration::Face(id, step));
		if step >= FACE_STEPS.len() {
			self.sky.face = None;
			self.pending_cmds.push(BackendCmd::FinishFace { id });
			return;
		}
		let first = step == 0;
		self.sky.face = Some(FaceWait {
			since: now,
			ask: Some(if first { now } else { now + FACE_RELAX }),
			held: 0.,
		});
		self.pending_cmds.push(BackendCmd::MeasureFace { id, step, begin: true });
		if !first {
			self.sound = Some(Sound::Next);
		}
	}

	/// 表情と目のうち、読み取れなかった物。
	fn unread_face_parts(&self, id: u32) -> Vec<Msg> {
		let Some(p) = self.capturers.iter().find(|c| c.id == id).and_then(|c| self.profile_of(c)) else {
			return Vec::new();
		};
		[
			("smileLeft", Msg::RangeSmile),
			("mouthOpen", Msg::RangeMouth),
			("blinkLeft", Msg::RangeBlink),
			("gazeLeftYaw", Msg::RangeSide),
			("gazeLeftPitch", Msg::RangeUpDown),
		]
		.into_iter()
		.filter(|(name, _)| p.get(&[RUN, MOD, "faceRange", "channels", name]).is_none())
		.map(|(_, msg)| msg)
		.collect()
	}

	/// 下に出す知らせ。止まった知らせは、ほかの知らせが消えた後も残る。
	pub fn banner(&self) -> Option<String> {
		self.status_banner
			.clone()
			.or_else(|| self.stopped.last().map(|(_, text)| text.clone()))
	}

	/// いま困っていること。窓が見えない時に、タスクバーの隅で見せる。
	pub fn trouble(&self) -> Option<String> {
		let stopped = self.stopped.last().map(|(_, text)| text.clone());
		stopped.or_else(|| {
			let told = |c: &&CapturerView| self.quiet.get(&c.id) == Some(&None);
			self.capturers.iter().find(told).map(|c| self.no_signal(c))
		})
	}

	/// 動きが来ない状態が続いたら、1度だけ知らせる。
	/// 録っていた入力が止まったら、そこまでを残す。終わった再生は止める。
	fn watch_clips(&mut self, now: Instant) {
		if let Some(r) = &self.recording {
			let going = self.capturers.iter().any(|c| c.id == r.capturer && c.recording);
			if !going && now.duration_since(r.since) >= RECORDING_SEEN {
				self.keep_recording();
			}
		}
		for c in self.capturers.iter().filter(|c| c.finished) {
			if self.wanted.contains(&c.profile_id) {
				self.wanted.retain(|w| *w != c.profile_id);
				self.pending_cmds.push(BackendCmd::StopCapturer { id: c.id });
				self.status_banner = Some(self.i18n.format(Msg::NotePlayed, &[("name", &c.name)]));
			}
		}
	}

	fn watch_silence(&mut self, now: Instant) {
		let silent: Vec<u32> = self
			.capturers
			.iter()
			.filter(|c| self.condition(c) == Condition::NoSignal)
			// iPhone やほかのアプリは、後から送り始めることがある。
			.filter(|c| c.health != Health::Silent || self.profile_of(c).is_some_and(|p| p.engine() == Engine::Camera))
			.map(|c| c.id)
			.collect();
		self.quiet.retain(|id, _| silent.contains(id));
		for id in silent {
			let since = self.quiet.entry(id).or_insert(Some(now));
			if since.is_some_and(|at| now.duration_since(at) >= SILENCE) {
				*since = None;
				let c = self.capturers.iter().find(|c| c.id == id).expect("just listed");
				let (alarm, profile_id) = (self.no_signal(c), c.profile_id.clone());
				if c.health == Health::Stuck {
					self.pending_cmds.push(BackendCmd::StopCapturer { id });
					if self.revive(&profile_id, now) {
						continue;
					}
					self.pending_cmds.pop();
				}
				self.alarm = Some(alarm);
			}
		}
	}

	/// まとめて始める元。前に使っていた組、なければ同じグループの、受け持ちが重ならない物。
	pub fn starters(&self) -> Vec<usize> {
		let kept: Vec<usize> = self
			.settings
			.together
			.iter()
			.filter_map(|id| self.profiles.iter().position(|p| p.id == *id))
			.collect();
		if !kept.is_empty() {
			return kept;
		}
		let Some(first) = self.current_profile() else { return Vec::new() };
		let group = first.text(&["group"]).trim();
		let mut out = vec![self.selected_profile];
		if !group.is_empty() {
			for (i, p) in self.profiles.iter().enumerate() {
				let uses: Vec<_> = out.iter().chain([&i]).map(|i| self.profiles[*i].uses()).collect();
				if !out.contains(&i) && p.text(&["group"]).trim() == group && crate::sky::group(&uses).len() == 1 {
					out.push(i);
				}
			}
		}
		out
	}

	/// 動かしている組を、次に始める時のために覚える。
	fn remember_together(&mut self) {
		if !self.wanted.is_empty() && self.wanted != self.settings.together {
			self.settings.together = self.wanted.clone();
			self.save_settings();
		}
	}

	pub fn stop_all(&mut self) {
		self.wanted.clear();
		self.pending_cmds.push(BackendCmd::StopAll);
	}

	/// 声で口を動かす設定が、いま本当に効いているか。効いていなければ、その理由。
	pub fn voice_state(&self, index: usize) -> Vec<(Dot, String)> {
		let (Some(p), Some(c)) = (self.profiles.get(index), self.running(index)) else {
			return Vec::new();
		};
		let mut out = Vec::new();
		if p.uses().mouth {
			let heard = self.hears(c);
			let (dot, msg) = if heard {
				(Dot::Good, Msg::VoiceHeard)
			} else {
				(Dot::Need, Msg::VoiceSilent)
			};
			out.push((dot, self.tr(msg).to_string()));
		}
		// 顔から口が取れている元があると、U.N. Avatar はそちらを使う。
		let face = |c: &&CapturerView| self.uses(c).face && matches!(self.condition(c), Condition::Good | Condition::NoTarget);
		if let Some(other) = self.capturers.iter().find(face) {
			out.push((Dot::Need, self.i18n.format(Msg::VoiceYields, &[("name", &other.name)])));
		}
		out
	}

	/// 時間で進むことを進める。次に起こしてほしい時刻を返す。
	pub fn tick(&mut self, now: Instant) -> Option<Instant> {
		let trying = self.try_changes(now);
		self.tick_notes(now).into_iter().chain(trying).min()
	}

	/// 動いている元への変更を、保存を待たずに効かせる。
	fn try_changes(&mut self, now: Instant) -> Option<Instant> {
		let changed: Vec<(usize, Json)> = (0..self.profiles.len())
			.filter(|i| self.running(*i).is_some())
			.filter_map(|i| Some((i, self.profiles[i].motion()?)))
			.filter(|(i, motion)| self.live.get(&self.profiles[*i].id).is_some_and(|live| live != motion))
			.collect();
		if changed.is_empty() {
			self.try_at = None;
			return None;
		}
		let at = *self.try_at.get_or_insert(now + SETTLE);
		if now < at {
			return Some(at);
		}
		self.try_at = None;
		for (i, motion) in changed {
			if let Ok(profile) = self.profiles[i].profile() {
				self.live.insert(profile.id.clone(), motion);
				self.pending_cmds.push(BackendCmd::TryProfile(Box::new(profile)));
			}
		}
		None
	}

	fn tick_notes(&mut self, now: Instant) -> Option<Instant> {
		let pose = match self.sky.calibration {
			Some(Calibration::Ready(id, at)) if now >= at => {
				self.sky.calibration = Some(Calibration::Measuring(id));
				self.pending_cmds.push(BackendCmd::CalibrateNeutral { id, pose: "U".into() });
				None
			}
			Some(Calibration::FaceSoon(id, at)) if now >= at => {
				self.next_face(id, 0);
				Some(now)
			}
			Some(Calibration::Face(id, step)) => match self.sky.face.as_mut() {
				Some(FaceWait { ask: ask @ Some(_), .. }) => {
					if ask.is_some_and(|at| now >= at) {
						*ask = None;
						self.pending_cmds.push(BackendCmd::MeasureFace { id, step, begin: false });
					}
					*ask
				}
				_ => None,
			},
			Some(Calibration::RecordSoon(id, at)) if now >= at => {
				self.sky.calibration = Some(Calibration::Record(id));
				self.sound = Some(Sound::Next);
				self.pending_cmds.push(BackendCmd::BeginRecording {
					id,
					as_sent: self.settings.record_as_sent,
				});
				Some(now)
			}
			Some(Calibration::Record(_)) => Some(now + Duration::from_millis(250)),
			Some(Calibration::Ready(..) | Calibration::FaceSoon(..) | Calibration::RecordSoon(..)) => {
				Some(now + Duration::from_millis(100))
			}
			_ => None,
		};
		let left = self.sky.calibration.and_then(Calibration::countdown);
		let left = left.map_or(0, |at| at.saturating_duration_since(now).as_millis().div_ceil(1000) as u64);
		if left != self.counted {
			self.counted = left;
			if left > 0 {
				self.sound = Some(Sound::Tick);
			}
		}
		let Some(text) = &self.status_banner else {
			self.banner_seen = None;
			return pose;
		};
		if self.banner_seen.as_ref().is_none_or(|(seen, _)| seen != text) {
			self.banner_seen = Some((text.clone(), now));
		}
		// 長い文ほど、読む時間を取る。
		let stay = Duration::from_millis(3_500 + text.chars().count() as u64 * 90);
		let until = self.banner_seen.as_ref().map(|(_, at)| *at + stay)?;
		if now >= until {
			(self.status_banner, self.banner_seen) = (None, None);
			return pose;
		}
		pose.into_iter().chain([until]).min()
	}

	// ───────── 保存と片付け ─────────

	fn save_profile(&mut self, index: usize, overwrite: bool) -> bool {
		if self.preview_mode {
			return true;
		}
		let store = self.store();
		let Some(p) = self.profiles.get_mut(index) else { return false };
		match p.save(&store, overwrite) {
			Ok(()) => {
				let id = p.id.clone();
				if self.running(index).is_some() {
					if let Some(motion) = self.profiles[index].motion() {
						self.live.insert(id.clone(), motion);
					}
					self.pending_cmds.push(BackendCmd::SyncProfileDocument { profile_id: id });
				}
				true
			}
			Err(SaveError::Changed) => {
				self.ask = Some(Ask::Changed(index));
				false
			}
			Err(SaveError::Io(reason)) => {
				self.log(LogLevel::Error, format!("Save failed: {reason}"));
				self.say(Msg::NoteSaveFailed);
				false
			}
		}
	}

	/// 窓を閉じる。保存していない変更があれば、先にたずねる。
	pub fn leave(&mut self) {
		self.commit_active_field();
		if self.unsaved() > 0 {
			self.ask = Some(Ask::Exit)
		} else {
			self.exit_now = true
		}
	}

	fn answer(&mut self, choice: usize) {
		let Some(ask) = self.ask.take() else { return };
		match (ask, choice) {
			(Ask::Exit, 0) => {
				let dirty: Vec<usize> = (0..self.profiles.len()).filter(|i| self.profiles[*i].unsaved()).collect();
				// 1つでも保存できなければ、閉じずに理由を見せる。
				self.exit_now = dirty.into_iter().all(|i| self.save_profile(i, false));
			}
			(Ask::Exit, 1) => self.exit_now = true,
			(Ask::PutAway(index), 0) => self.put_away(index),
			(Ask::NewCode, 0) => match lan_code::generate() {
				Ok(code) => self.use_code(code, Msg::NoteCodeMade),
				Err(reason) => {
					self.log(LogLevel::Error, reason);
					self.say(Msg::NoteCodeFailed);
				}
			},
			(Ask::Changed(index), 0) => match source::read_one(&self.store(), &self.profiles[index].id) {
				Ok(disk) => self.profiles[index] = Source::from_saved(disk),
				Err(reason) => {
					self.log(LogLevel::Error, reason);
					self.say(Msg::NoteReadFailed);
				}
			},
			(Ask::Changed(index), 1) if self.save_profile(index, true) => {
				self.say(Msg::NoteSaved);
			}
			_ => {}
		}
	}

	fn put_away(&mut self, index: usize) {
		if self.preview_mode || index >= self.profiles.len() {
			return;
		}
		if self.running(index).is_some() {
			return self.say(Msg::NotePutAwayRunning);
		}
		match source::put_away(&self.store(), &self.profiles[index]) {
			Ok(()) => {
				self.profiles.remove(index);
				self.selected_profile = self.selected_profile.min(self.profiles.len().saturating_sub(1));
				self.away = source::list_away(&self.store());
				self.say(Msg::NotePutAway);
			}
			Err(reason) => {
				self.log(LogLevel::Error, format!("Put away failed: {reason}"));
				self.say(Msg::NotePutAwayFailed);
			}
		}
	}

	fn put_back(&mut self, index: usize) {
		let Some(item) = self.can_put_back().get(index).map(|a| (*a).clone()) else {
			return;
		};
		if self.preview_mode {
			return;
		}
		match source::put_back(&self.store(), &item) {
			Ok(source) => {
				self.profiles.push(source);
				self.select(self.profiles.len() - 1);
				self.say(Msg::NotePutBack);
			}
			Err(reason) => {
				self.log(LogLevel::Error, format!("Put back failed: {reason}"));
				self.say(Msg::NotePutBackFailed);
			}
		}
	}

	fn select(&mut self, index: usize) {
		let Some(p) = self.profiles.get(index) else { return };
		if index != self.selected_profile {
			self.tab_scroll[Self::tab_index(Tab::Sources)] = 0.;
		}
		if !self.preview_mode && !p.is_new() {
			let _ = self.store().set_selected_profile_id(&p.id);
		}
		self.selected_profile = index;
		self.want_formats();
	}

	/// 選んでいるカメラで何が出せるかを、まだ知らなければ調べる。
	fn want_formats(&mut self) {
		if let Some(p) = self.current_profile().filter(|p| p.recorded()) {
			let path = p.text(&[PIPE, "inputPath"]).to_string();
			if self.tab == Tab::Sources && !self.preview_mode && !self.clips.contains_key(&path) {
				self.pending_cmds.push(BackendCmd::ReadClip(path));
			}
			return;
		}
		let Some(p) = self.current_profile().filter(|p| p.engine() == Engine::Camera) else {
			return;
		};
		let id = self.camera_id(p).to_string();
		if self.tab == Tab::Sources && !self.preview_mode && !self.formats.contains_key(&id) {
			self.pending_cmds.push(BackendCmd::ReadFormats(id));
		}
	}

	fn save_settings(&mut self) -> bool {
		if self.preview_mode {
			return true;
		}
		if let Err(reason) = self.settings.save() {
			self.log(LogLevel::Error, format!("Settings: {reason}"));
			self.say(Msg::NoteSaveFailed);
			return false;
		}
		true
	}

	pub fn persist_window_placement(&mut self, pos: Option<(i32, i32)>, size: (u32, u32)) {
		if size.0 >= 960 && size.1 >= 620 {
			self.settings.window_size = Some(size);
			self.settings.window_pos = pos.or(self.settings.window_pos);
			self.save_settings();
		}
	}

	fn edit_running(&mut self, id: u32, section: Section) {
		let at = self
			.capturers
			.iter()
			.find(|c| c.id == id)
			.and_then(|c| self.profiles.iter().position(|p| p.id == c.profile_id));
		if let Some(index) = at {
			(self.tab, self.section) = (Tab::Sources, section);
			self.select(index);
			self.set_current_scroll(0.);
		}
	}

	pub fn apply(&mut self, action: Action) {
		if !matches!(action, Action::FocusField(_)) {
			self.commit_active_field();
		}
		match action {
			Action::Tab(tab) => {
				self.tab = tab;
				self.code_shown = false;
				self.want_formats();
			}
			Action::SelectPref(pref) => {
				self.pref = pref;
				self.tab_scroll[Self::tab_index(Tab::Settings)] = 0.;
			}
			Action::SeeRecords => {
				(self.tab, self.pref, self.log_filter) = (Tab::Settings, Pref::Records, LogFilter::Warn);
				self.set_current_scroll(0.);
			}
			Action::DismissNote => {
				if self.status_banner.take().is_none() {
					self.stopped.pop();
				}
			}
			Action::Answer(choice) => self.answer(choice),
			Action::FocusField(id) => self.focus_field(id),
			Action::PickSource(id) => self.sky.selected = Some(id),
			Action::LaunchProfile(index) => {
				let Some(p) = self.profiles.get(index) else { return };
				if p.dirty() && !self.save_profile(index, false) {
					return;
				}
				if self.profiles[index].sends_far() {
					self.make_code();
				}
				let p = &self.profiles[index];
				let command = BackendCmd::LaunchCapturer {
					profile_id: p.id.clone(),
					profile_name: p.name(),
				};
				let id = p.id.clone();
				self.pending_cmds.push(command);
				if let Some(motion) = self.profiles[index].motion() {
					self.live.insert(id.clone(), motion);
				}
				self.stopped.retain(|(s, _)| *s != id);
				self.revived.remove(&id);
				if !self.wanted.contains(&id) {
					self.wanted.push(id);
				}
				self.remember_together();
				self.select(index);
			}
			Action::LaunchTogether => {
				let (list, selected) = (self.starters(), self.selected_profile);
				for index in list {
					self.apply(Action::LaunchProfile(index));
				}
				self.select(selected);
			}
			Action::Restart(id) => {
				let Some(c) = self.capturers.iter().find(|c| c.id == id) else {
					return;
				};
				let Some(index) = self.profiles.iter().position(|p| p.id == c.profile_id) else {
					return;
				};
				self.pending_cmds.push(BackendCmd::StopCapturer { id });
				self.apply(Action::LaunchProfile(index));
			}
			Action::StopCapturer(id) => {
				if let Some(c) = self.capturers.iter().find(|c| c.id == id) {
					self.wanted.retain(|w| *w != c.profile_id);
				}
				self.remember_together();
				self.pending_cmds.push(BackendCmd::StopCapturer { id });
			}
			Action::Calibrate(id) => {
				// 姿勢を作る間を取り、手本と残り秒数を「星座」に出す。
				self.sky.calibration = Some(Calibration::Ready(id, Instant::now() + self.settings.pose_delay));
				self.sky.selected = Some(id);
				self.tab = Tab::Home;
			}
			Action::MatchFace(id) => {
				self.sky.calibration = Some(Calibration::FaceReady(id));
				self.sky.selected = Some(id);
				self.tab = Tab::Home;
			}
			Action::BeginFace => {
				if let Some(Calibration::FaceReady(id)) = self.sky.calibration {
					self.sky.calibration = Some(Calibration::FaceSoon(id, Instant::now() + self.settings.pose_delay));
				}
			}
			Action::SkipFace => {
				if let Some(Calibration::Face(id, step @ 1..)) = self.sky.calibration
					&& step < FACE_STEPS.len()
				{
					self.next_face(id, step + 1);
				}
			}
			Action::CancelPose => self.sky.calibration = None,
			// 録れるのは、一度に1つ。
			Action::Record(_) if self.recording.is_some() => {}
			Action::Record(id) => {
				self.sky.calibration = Some(Calibration::RecordSoon(id, Instant::now() + self.settings.pose_delay));
				self.sky.selected = Some(id);
				self.tab = Tab::Home;
			}
			Action::EndRecording => {
				if let Some(r) = &self.recording {
					self.pending_cmds.push(BackendCmd::EndRecording { id: r.capturer });
				}
			}
			Action::ToggleRecordAsSent => {
				self.settings.record_as_sent ^= true;
				self.save_settings();
			}
			Action::PickRepeat(on) => self.edit(|p| p.set(&CLIP_REPEAT, on)),
			Action::OpenRecordings => {
				if let Some(folder) = self
					.current_profile()
					.and_then(|p| Path::new(p.text(&[PIPE, "inputPath"])).parent())
				{
					self.pending_cmds.push(BackendCmd::RevealDir(folder.to_path_buf()));
				}
			}
			Action::ExportClip(kind) => {
				let Some(from) = self.current_profile().map(|p| PathBuf::from(p.text(&[PIPE, "inputPath"]))) else {
					return;
				};
				let name = from.with_extension(kind.extension());
				let mut dialog = rfd::FileDialog::new().add_filter(kind.extension(), &[kind.extension()]);
				if let Some(folder) = from.parent() {
					dialog = dialog.set_directory(folder);
				}
				if let Some(name) = name.file_name() {
					dialog = dialog.set_file_name(name.to_string_lossy());
				}
				if let Some(to) = dialog.save_file() {
					self.export_clip(from, to);
				}
			}
			Action::AddSource => {
				let name = self.tr(Msg::SourceNewName).to_string();
				self.profiles.push(Source::create(self.free_id("source"), &name));
				(self.tab, self.section) = (Tab::Sources, Section::Input);
				self.select(self.profiles.len() - 1);
			}
			Action::EditSource(id) => self.edit_running(id, Section::Input),
			Action::EditTarget(id) => self.edit_running(id, Section::Targets),
			Action::SelectProfile(index) => self.select(index),
			Action::SelectSection(section) => {
				self.section = section;
				self.code_shown = false;
				self.set_current_scroll(0.);
			}
			Action::Duplicate => {
				let Some(p) = self.current_profile() else { return };
				let name = self.i18n.format(Msg::CopyName, &[("name", &p.name())]);
				let copy = p.duplicate(self.free_id(&p.id), &name);
				self.profiles.push(copy);
				self.section = Section::Input;
				self.select(self.profiles.len() - 1);
			}
			Action::AskPutAway => self.ask = Some(Ask::PutAway(self.selected_profile)),
			Action::PutBack(index) => self.put_back(index),
			Action::Save => {
				if self.save_profile(self.selected_profile, false) {
					self.say(Msg::NoteSaved);
				}
			}
			Action::Revert => {
				let index = self.selected_profile;
				match self.profiles.get_mut(index) {
					Some(p) if p.is_new() => {
						self.profiles.remove(index);
						self.selected_profile = index.saturating_sub(1);
					}
					Some(p) => p.revert(),
					None => {}
				}
			}
			Action::ExpressionOnly => self.edit(Source::select_expression_only),
			Action::PickEngine(engine) => {
				self.edit(|p| p.set_engine(engine));
				self.want_formats();
			}
			Action::PickCamera(i) => {
				let Some(id) = self.cameras.get(i).map(|c| c.id.clone()) else {
					return;
				};
				self.edit(|p| p.set(&[RUN, "device"], id));
				self.want_formats();
			}
			Action::PickSize(i) => {
				let Some((w, h)) = self.current_profile().and_then(|p| self.sizes(p).get(i).copied()) else {
					return;
				};
				self.edit(|p| {
					p.set(&[RUN, "resolution"], format!("{w}x{h}"));
					p.remove(&[PIPE, "inputWidth"]);
					p.remove(&[PIPE, "inputHeight"]);
				});
				// 新しい大きさで出せない速さは、残しても動かない。
				let rates = self.current_profile().map(|p| self.rates_offered(p)).unwrap_or_default();
				let now = self.current_profile().and_then(|p| p.number(&[PIPE, "inputFps"])).map(|n| n as u32);
				match now {
					Some(now) if !rates.is_empty() && !rates.contains(&now) => self.set_rate(rates.last().copied()),
					now => self.set_rate(now),
				}
			}
			Action::PickRate(i) => {
				let rate = i
					.checked_sub(1)
					.and_then(|i| self.current_profile().and_then(|p| self.rates(p).get(i).copied()));
				self.set_rate(rate);
			}
			Action::PickShutter(i) => {
				let value = i
					.checked_sub(1)
					.and_then(|i| self.current_profile().and_then(|p| self.shutter_choices(p).get(i).copied()));
				self.edit(|p| match value {
					Some(value) => p.set(&[RUN, "cameraExposure"], value),
					None => p.remove(&[RUN, "cameraExposure"]),
				});
			}
			Action::PickMic(i) => {
				let name = i.checked_sub(1).and_then(|i| self.mics.get(i).cloned());
				self.edit(|p| match name {
					Some(name) => p.set(&[RUN, "microphoneDevice"], name),
					None => p.remove(&[RUN, "microphoneDevice"]),
				});
			}
			Action::PickFile => {
				if let Some(path) = rfd::FileDialog::new().pick_file() {
					self.edit(|p| {
						let before = p.plays_as_sent();
						p.set_file(&path.display().to_string());
						if !before && p.plays_as_sent() {
							p.play_as_is();
						}
					});
					self.want_formats();
				}
			}
			Action::ToggleMic => self.edit(|p| {
				let next = !p.flag(&[RUN, "microphoneEnabled"]).unwrap_or(false);
				p.set(&[RUN, "microphoneEnabled"], next);
			}),
			Action::ToggleTarget(i) => self.edit(|p| {
				let next = !p.targets()[i];
				p.set(&[RUN, TARGET_KEYS[i]], next);
			}),
			Action::ToggleLan => {
				self.make_code();
				self.edit(|p| {
					let next = !p.sends_far();
					p.set(&[RUN, "zenohLanEnabled"], next);
				});
			}
			Action::ShowCode => self.code_shown = !self.code_shown,
			Action::CopyCode => {
				self.to_copy = Some(self.settings.lan_code.clone());
				self.say(Msg::NoteCodeCopied);
			}
			Action::AskNewCode => self.ask = Some(Ask::NewCode),
			Action::RefreshDevices => {
				self.formats.clear();
				self.pending_cmds.push(BackendCmd::RefreshDevices);
			}
			Action::PickSmooth(i) => self.edit(|p| knobs::set_smoothing(p, i)),
			Action::PickEffort(i) => self.edit(|p| knobs::set_effort(p, i)),
			Action::Knob(i) => self.edit(|p| KNOBS[i].toggle(p)),
			Action::KnobChoice(i, choice) => self.edit(|p| KNOBS[i].choose(p, choice)),
			Action::KnobReset(i) => self.edit(|p| KNOBS[i].reset(p)),
			Action::Slide(_) => {}
			Action::BuildFaceModel(id) => self.pending_cmds.push(BackendCmd::BuildFaceHeadModel { id }),
			Action::TogglePosture => self.edit(|p| {
				let path = [RUN, MOD, "neutralCalibrationEnabled"];
				let next = !p.flag(&path).unwrap_or(false);
				p.set(&path, next);
			}),
			Action::ToggleFaceModel => self.edit(|p| {
				let path = [RUN, MOD, "facePoseModel", "enabled"];
				let next = !p.flag(&path).unwrap_or(false);
				p.set(&path, next);
			}),
			Action::ToggleFaceRange => self.edit(|p| {
				let path = [RUN, MOD, "faceRange", "enabled"];
				let next = !p.flag(&path).unwrap_or(false);
				p.set(&path, next);
			}),
			Action::Snapshot(id) => self.pending_cmds.push(BackendCmd::SaveSnapshot { id }),
			Action::PickTheme(option) => {
				self.settings.theme_mode = option.to_pref();
				self.save_settings();
			}
			Action::SetLocale(i) => {
				let next = i
					.checked_sub(1)
					.and_then(|i| self.i18n.available().get(i).cloned())
					.unwrap_or_default();
				self.i18n
					.set_preference(if next.is_empty() { "system" } else { &next }, self.has_ja_font);
				self.settings.locale = next;
				self.save_settings();
			}
			Action::ToggleSetting(toggle) => {
				let s = &mut self.settings;
				let value = match toggle {
					SettingToggle::SystemTray => &mut s.system_tray_enabled,
					SettingToggle::MinimizeToTray => &mut s.minimize_to_tray,
					SettingToggle::CloseToTray => &mut s.close_to_tray_while_running,
					SettingToggle::StartMinimized => &mut s.start_minimized_to_tray,
					SettingToggle::AutoLaunch => &mut s.auto_launch,
				};
				*value = !*value;
				self.save_settings();
			}
			Action::PickFfmpeg => {
				if let Some(path) = rfd::FileDialog::new().pick_file() {
					self.settings.ffmpeg = path.display().to_string();
					self.save_settings();
				}
			}
			Action::SetLogFilter(filter) => {
				self.log_filter = filter;
				self.set_current_scroll(0.);
			}
			Action::ExportLogs => {
				let content = self
					.logs
					.iter()
					.map(|l| format!("[{}] {:?} {}", l.time, l.level, l.text))
					.collect::<Vec<_>>()
					.join("\n");
				self.pending_cmds.push(BackendCmd::ExportLogs { content });
			}
			Action::ClearLogs => self.logs.clear(),
			Action::OpenFolder => self.pending_cmds.push(BackendCmd::RevealDir(self.dir.clone())),
			Action::CheckUpdates => self.pending_cmds.push(BackendCmd::LaunchUnpm),
		}
	}

	/// カメラが本当に出せる速さ。分からなければ空。
	fn rates_offered(&self, p: &Source) -> Vec<u32> {
		let size = size_of(p);
		let mut rates: Vec<_> = self
			.formats
			.get(self.camera_id(p))
			.into_iter()
			.flatten()
			.filter(|f| Some((f.width, f.height)) == size)
			.map(|f| f.fps)
			.collect();
		rates.sort_unstable();
		rates
	}

	fn set_rate(&mut self, rate: Option<u32>) {
		// その大きさと速さを出せる形式を選ぶ。小さく送れる MJPG があれば、それを使う。
		let pixel = self.current_profile().and_then(|p| {
			let size = size_of(p);
			let fits = self
				.formats
				.get(self.camera_id(p))?
				.iter()
				.filter(|f| Some((f.width, f.height)) == size && Some(f.fps) == rate);
			fits.max_by_key(|f| f.pixel == "MJPG").map(|f| f.pixel.clone())
		});
		self.edit(|p| {
			match rate {
				Some(rate) => p.set(&[PIPE, "inputFps"], rate),
				None => p.remove(&[PIPE, "inputFps"]),
			}
			match pixel {
				Some(pixel) => p.set(&[PIPE, "inputPixelFormat"], pixel),
				None if rate.is_none() => p.remove(&[PIPE, "inputPixelFormat"]),
				None => {}
			}
		});
	}
}

pub fn size_of(p: &Source) -> Option<(u32, u32)> {
	let (w, h) = p.text(&[RUN, "resolution"]).split_once('x')?;
	Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn on_disk(dir: &Path) -> AppState {
		let mut s = AppState::preview_sample(Tab::Sources, ThemePreference::System, "ja-JP");
		s.dir = dir.to_path_buf();
		s.settings.path = Some(dir.join("settings.toml"));
		s.preview_mode = false;
		s.capturers.clear();
		for p in &mut s.profiles {
			assert!(p.save(&CoreProfileDocumentStore::from_user_dir(dir), false).is_ok());
		}
		s
	}

	#[test]
	fn settings_use_the_names_the_engine_and_the_old_window_read() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("settings.toml");
		std::fs::write(
			&path,
			"calibrationStartDelaySeconds = 7\nuiLocale = \"en-US\"\nffmpegPath = \"C:/a/ffmpeg.exe\"\nunknownThing = 1\n",
		)
		.unwrap();
		let (mut s, error) = Settings::load(path.clone());
		assert!(error.is_none());
		assert_eq!((s.locale.as_str(), s.pose_delay.as_secs()), ("en-US", 7));
		s.save().unwrap();
		let text = std::fs::read_to_string(&path).unwrap();
		assert!(
			text.contains("externalToolsFfmpegPath = \"C:/a/ffmpeg.exe\"")
				&& text.contains("locale = \"en-US\"")
				&& text.contains("unknownThing = 1")
		);
		assert!(!text.contains("uiLocale") && !text.contains("ffmpegPath ="));
		// 壊れたファイルは、直せるようにそのまま残す。
		std::fs::write(&path, "themeMode = ").unwrap();
		let (mut s, error) = Settings::load(path.clone());
		assert!(error.is_some() && s.save().is_ok());
		assert_eq!(std::fs::read_to_string(&path).unwrap(), "themeMode = ");
	}

	#[test]
	fn a_source_that_stopped_stays_on_screen_until_it_is_seen() {
		let mut s = AppState::preview_sample(Tab::Home, ThemePreference::System, "ja-JP");
		s.handle_backend_event(BackendEvent::Notice(Notice::StoppedItself("desk".into(), "机".into())));
		assert!(s.alarm.take().is_some() && s.trouble().is_some());
		let told = s.banner().unwrap();
		s.say(Msg::NoteSaved);
		assert_ne!(s.banner().unwrap(), told);
		let start = Instant::now();
		s.tick(start);
		s.tick(start + Duration::from_secs(60));
		assert_eq!(s.banner(), Some(told));
		s.apply(Action::DismissNote);
		assert_eq!((s.banner(), s.trouble()), (None, None));
		s.handle_backend_event(BackendEvent::Notice(Notice::StoppedItself("desk".into(), "机".into())));
		s.apply(Action::LaunchProfile(0));
		assert_eq!(s.banner(), None);
	}

	#[test]
	fn a_source_that_stopped_is_started_again_but_not_for_ever() {
		let dir = tempfile::tempdir().unwrap();
		let mut s = on_disk(dir.path());
		s.apply(Action::LaunchProfile(0));
		let id = s.profiles[0].id.clone();
		s.profiles[0].set(&[RUN, "microphoneEnabled"], true);
		let launches = |s: &mut AppState| {
			let sent = std::mem::take(&mut s.pending_cmds);
			sent.iter().filter(|c| matches!(c, BackendCmd::LaunchCapturer { .. })).count()
		};
		assert_eq!(launches(&mut s), 1);
		let stop = |s: &mut AppState| s.handle_backend_event(BackendEvent::Notice(Notice::StoppedItself(id.clone(), "机".into())));
		for _ in 0..REVIVALS {
			stop(&mut s);
			assert_eq!((launches(&mut s), s.trouble()), (1, None));
			// 保存していない変更は消さず、本体が使っている物とも取り違えない。
			assert!(s.profiles[0].dirty() && s.live[&id] != s.profiles[0].motion().unwrap());
		}
		stop(&mut s);
		assert_eq!(launches(&mut s), 0);
		assert!(s.trouble().is_some() && s.alarm.is_some());
		// 自分で始め直せば、また数え直す。止めた物は、始めない。
		s.apply(Action::LaunchProfile(0));
		stop(&mut s);
		assert_eq!(launches(&mut s), 2);
		s.stop_all();
		stop(&mut s);
		assert_eq!(launches(&mut s), 0);
	}

	#[test]
	fn a_frozen_source_is_replaced() {
		let mut s = AppState::preview_sample(Tab::Home, ThemePreference::System, "ja-JP");
		s.capturers.truncate(1);
		let (id, profile) = (s.capturers[0].id, s.capturers[0].profile_id.clone());
		s.capturers[0].health = Health::Stuck;
		s.wanted = vec![profile.clone()];
		s.pending_cmds.clear();
		let mut now = Instant::now();
		for _ in 0..REVIVALS {
			s.quiet.clear();
			s.watch_silence(now);
			assert!(s.pending_cmds.is_empty());
			now += SILENCE;
			s.watch_silence(now);
			let sent = std::mem::take(&mut s.pending_cmds);
			let [BackendCmd::StopCapturer { id: old }, BackendCmd::LaunchCapturer { profile_id, .. }] = &sent[..] else {
				panic!("{sent:?}")
			};
			assert_eq!((*old, profile_id, s.alarm.is_none()), (id, &profile, true));
		}
		s.quiet.clear();
		s.watch_silence(now);
		s.watch_silence(now + SILENCE);
		assert!(s.pending_cmds.is_empty() && s.alarm.is_some());
	}

	#[test]
	fn matching_the_face_goes_through_every_step_and_can_be_stopped() {
		let mut s = AppState::preview_sample(Tab::Sources, ThemePreference::System, "ja-JP");
		s.capturers.truncate(1);
		let id = s.capturers[0].id;
		let tell = |s: &mut AppState, notice| s.handle_backend_event(BackendEvent::Notice(notice));
		s.pending_cmds.clear();
		s.apply(Action::MatchFace(id));
		// 窓を動かし終えて押すまでは、いくら待っても数え始めない。
		assert_eq!(s.tick(Instant::now() + Duration::from_secs(60)), None);
		assert!(s.pending_cmds.is_empty() && s.sound.is_none() && s.sky.calibration.unwrap().wants_center());
		s.apply(Action::BeginFace);
		s.tick(Instant::now());
		assert_eq!((s.tab, s.sound.take()), (Tab::Home, Some(Sound::Tick)));
		s.tick(Instant::now() + s.settings.pose_delay);
		for (step, (_, title)) in FACE_STEPS.iter().enumerate() {
			let sent = std::mem::take(&mut s.pending_cmds);
			assert!(
				matches!(sent[..], [BackendCmd::MeasureFace { step: at, begin: true, .. }] if at == step),
				"{sent:?}"
			);
			// いくら待たせても、その顔をするまで進まない。
			for _ in 0..3 {
				s.tick(Instant::now() + Duration::from_secs(2));
				let sent = std::mem::take(&mut s.pending_cmds);
				assert!(
					matches!(sent[..], [BackendCmd::MeasureFace { step: at, begin: false, .. }] if at == step),
					"{sent:?}"
				);
				s.tick(Instant::now() + Duration::from_secs(2));
				assert!(s.pending_cmds.is_empty(), "返事が来るまで、重ねて聞かない");
				tell(&mut s, Notice::FaceStep(id, step, Some(0.)));
			}
			let late = Instant::now() + Duration::from_secs(60);
			assert_eq!(
				s.sky_heading(late),
				(
					s.tr(*title).into(),
					s.tr(if step == 0 { Msg::FaceStill } else { Msg::FaceHelp }).into()
				)
			);
			if step == 4 {
				s.apply(Action::SkipFace);
				continue;
			}
			// 前の顔の遅れた返事では進まない。
			tell(&mut s, Notice::FaceStep(id, step + 1, Some(1.)));
			tell(&mut s, Notice::FaceStep(id, step, Some(1.)));
		}
		assert!(matches!(s.pending_cmds[..], [BackendCmd::FinishFace { .. }]));
		tell(&mut s, Notice::FaceRange(id, true));
		assert_eq!((s.sky.calibration, s.sound.take()), (None, Some(Sound::Done)));
		// 1つも読めていないので、全部の名前を伝える。
		let told = s.banner().unwrap();
		assert!(
			["笑顔", "口", "まばたき", "横の視線", "上下の視線"]
				.iter()
				.all(|n| told.contains(n)),
			"{told}"
		);

		s.pending_cmds.clear();
		s.apply(Action::MatchFace(id));
		s.apply(Action::BeginFace);
		s.tick(Instant::now() + s.settings.pose_delay);
		s.apply(Action::CancelPose);
		tell(&mut s, Notice::FaceStep(id, 0, Some(1.)));
		assert_eq!((s.sky.calibration, s.pending_cmds.len()), (None, 1));
		s.apply(Action::MatchFace(id));
		s.apply(Action::BeginFace);
		s.tick(Instant::now() + s.settings.pose_delay);
		tell(&mut s, Notice::FaceStep(id, 0, None));
		assert_eq!((s.sky.calibration, s.sound), (None, Some(Sound::Failed)));
	}

	#[test]
	fn a_voice_that_does_nothing_says_why() {
		let mut s = AppState::preview_sample(Tab::Sources, ThemePreference::System, "ja-JP");
		s.profiles[0].set(&[RUN, MOD, "faceEnabled"], false);
		assert_eq!(s.voice_state(0).len(), 1);
		s.profiles[0].set(&[RUN, "microphoneEnabled"], true);
		let told = s.voice_state(0);
		assert!(told.len() == 2 && told[1].1.contains("iPhone"));
		s.capturers.truncate(1);
		assert_eq!(s.voice_state(0), [(Dot::Need, s.tr(Msg::VoiceSilent).to_string())]);
	}

	#[test]
	fn a_change_takes_effect_before_it_is_saved_and_can_be_undone() {
		let dir = tempfile::tempdir().unwrap();
		let mut s = on_disk(dir.path());
		s.apply(Action::LaunchProfile(0));
		s.capturers = AppState::preview_sample(Tab::Sources, ThemePreference::System, "ja-JP").capturers;
		s.capturers.truncate(1);
		s.pending_cmds.clear();
		let start = Instant::now();
		let voice = |s: &AppState| match &s.pending_cmds[..] {
			[BackendCmd::TryProfile(p)] => p.runtime_selection.as_ref().and_then(|r| r.microphone_enabled),
			other => panic!("{other:?}"),
		};
		// 名前だけの変更では、動きを途切れさせない。
		s.profiles[0].set(&["name"], "新しい名前");
		assert_eq!((s.tick(start), s.pending_cmds.len()), (None, 0));
		s.apply(Action::ToggleMic);
		assert!(s.tick(start).is_some() && s.pending_cmds.is_empty());
		s.tick(start + SETTLE);
		assert_eq!(voice(&s), Some(true));
		// 渡しただけで、ファイルには書いていない。
		let disk = Source::from_saved(source::read_one(&s.store(), "desk").unwrap());
		assert_eq!(disk.flag(&[RUN, "microphoneEnabled"]), None);
		assert!(s.profiles[0].dirty());
		s.pending_cmds.clear();
		s.tick(start + SETTLE * 3);
		assert!(s.pending_cmds.is_empty());
		s.apply(Action::Revert);
		s.tick(start + SETTLE * 4);
		s.tick(start + SETTLE * 5);
		assert_ne!(voice(&s), Some(true));
	}

	#[test]
	fn a_draft_is_handed_over_again_after_measuring() {
		let dir = tempfile::tempdir().unwrap();
		let mut s = on_disk(dir.path());
		s.apply(Action::LaunchProfile(0));
		s.capturers = AppState::preview_sample(Tab::Sources, ThemePreference::System, "ja-JP").capturers;
		s.capturers.truncate(1);
		let start = Instant::now();
		s.apply(Action::ToggleMic);
		s.tick(start);
		s.tick(start + SETTLE);
		s.pending_cmds.clear();
		// 測ると、本体は保存してある方へ戻る。
		let id = s.profiles[0].id.clone();
		s.handle_backend_event(BackendEvent::ProfileReloadNeeded(id));
		s.tick(start + SETTLE * 2);
		s.tick(start + SETTLE * 3);
		assert!(matches!(&s.pending_cmds[..], [BackendCmd::TryProfile(_)]));
	}

	#[test]
	fn a_code_that_cannot_be_kept_is_not_used() {
		let dir = tempfile::tempdir().unwrap();
		let mut s = on_disk(dir.path());
		s.settings.lan_code = "old".into();
		s.settings.path = Some(dir.path().join("settings.toml"));
		std::fs::create_dir(dir.path().join("settings.toml")).unwrap();
		s.use_code("new".into(), Msg::NoteSaved);
		assert_eq!(s.settings.lan_code, "old");
	}

	#[test]
	fn new_names_avoid_what_was_put_away_or_remembered() {
		let dir = tempfile::tempdir().unwrap();
		let mut s = on_disk(dir.path());
		assert_eq!(s.free_id("source"), "source-2");
		s.settings.together = vec!["source-2".into()];
		assert_eq!(s.free_id("source"), "source-3");
	}

	#[test]
	fn the_old_place_of_the_ffmpeg_setting_can_be_seen_and_cleared() {
		let raw: toml::Table = "[desktop.external_tools]\nffmpeg_path = 'C:/f.exe'".parse().unwrap();
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("settings.toml");
		let mut settings = Settings::read(raw, Some(path.clone()));
		assert_eq!(settings.ffmpeg, "C:/f.exe");
		settings.ffmpeg.clear();
		settings.save().unwrap();
		assert_eq!(Settings::load(path).0.ffmpeg, "");
	}

	#[test]
	fn measuring_never_saves_what_is_only_being_tried() {
		let mut disk = AppState::preview_sample(Tab::Sources, ThemePreference::System, "ja-JP")
			.profiles
			.remove(0);
		let mut tried = Source::from_saved(disk.profile().unwrap());
		tried.set(&[RUN, "microphoneEnabled"], true);
		tried.set(&[RUN, MOD, "neutralCalibrationPose"], "U");
		let mut target = disk.profile().unwrap();
		source::take_measured(&mut target, &tried.profile().unwrap()).unwrap();
		disk.rebase(target);
		assert_eq!(disk.flag(&[RUN, "microphoneEnabled"]), None);
		assert_eq!(disk.text(&[RUN, MOD, "neutralCalibrationPose"]), "U");
	}

	#[test]
	fn silence_is_told_once_and_again_after_it_recovers() {
		let mut s = AppState::preview_sample(Tab::Home, ThemePreference::System, "ja-JP");
		let start = Instant::now();
		let at = |s: &mut AppState, health, sec| {
			s.capturers[0].health = health;
			s.watch_silence(start + Duration::from_secs(sec));
			s.alarm.take().is_some()
		};
		assert!(!at(&mut s, Health::Stale, 0) && !at(&mut s, Health::Stale, 2));
		assert!(at(&mut s, Health::Stale, 5) && !at(&mut s, Health::Stuck, 9));
		assert_eq!(s.trouble(), Some(format!("「{}」が応答していません", s.capturers[0].name)));
		assert!(!at(&mut s, Health::Live, 10) && s.trouble().is_none());
		assert!(!at(&mut s, Health::Stuck, 11) && at(&mut s, Health::Stuck, 16));
	}

	#[test]
	fn what_ran_together_starts_together_again() {
		let dir = tempfile::tempdir().unwrap();
		let mut s = on_disk(dir.path());
		assert_eq!(s.starters(), [0]);
		// 前の版のグループ。受け持ちが重なる iPhone は、勝手に始めない。
		for p in &mut s.profiles {
			p.set(&["group"], "live");
		}
		assert_eq!(s.starters(), [0, 2]);
		s.apply(Action::LaunchProfile(1));
		s.apply(Action::LaunchProfile(2));
		assert_eq!(s.starters(), [1, 2]);
		// 片方が落ちても、窓を閉じても、組は忘れない。
		s.handle_backend_event(BackendEvent::Notice(Notice::StoppedItself("phone".into(), "iPhone".into())));
		s.stop_all();
		let (settings, _) = Settings::load(dir.path().join("settings.toml"));
		assert_eq!(settings.together, ["phone", "voice"]);
		s.pending_cmds.clear();
		s.apply(Action::LaunchTogether);
		assert_eq!(s.pending_cmds.len(), 2);
	}

	#[test]
	fn an_untouched_sample_never_asks_to_be_saved() {
		let mut s = on_disk(tempfile::tempdir().unwrap().path());
		s.profiles = vec![Source::sample("カメラ")];
		s.selected_profile = 0;
		s.leave();
		assert!(s.exit_now && s.ask.is_none());
		s.exit_now = false;
		s.apply(Action::PickSmooth(1));
		s.leave();
		assert_eq!((s.ask, s.exit_now), (Some(Ask::Exit), false));
	}

	#[test]
	fn unsaved_changes_are_asked_about_before_closing() {
		let dir = tempfile::tempdir().unwrap();
		let mut s = on_disk(dir.path());
		s.leave();
		assert!(s.exit_now);
		s.exit_now = false;
		s.apply(Action::PickSmooth(1));
		s.apply(Action::SelectProfile(1));
		s.leave();
		assert_eq!((s.ask, s.exit_now), (Some(Ask::Exit), false));
		s.apply(Action::Answer(0));
		assert!(s.exit_now && s.unsaved() == 0);
	}

	#[test]
	fn starting_an_edited_source_saves_it_first() {
		let dir = tempfile::tempdir().unwrap();
		let mut s = on_disk(dir.path());
		s.apply(Action::SelectProfile(0));
		s.apply(Action::ToggleTarget(1));
		s.pending_cmds.clear();
		s.apply(Action::LaunchProfile(0));
		assert!(matches!(&s.pending_cmds[..], [BackendCmd::LaunchCapturer { profile_id, .. }] if profile_id == "desk"));
		let disk = Source::from_saved(source::read_one(&s.store(), "desk").unwrap());
		assert_eq!(disk.targets(), [true, true, false]);
	}

	#[test]
	fn a_new_source_can_be_dropped_and_a_kept_one_comes_back() {
		let dir = tempfile::tempdir().unwrap();
		let mut s = on_disk(dir.path());
		s.apply(Action::AddSource);
		assert_eq!((s.profiles.len(), s.unsaved()), (4, 1));
		s.apply(Action::Revert);
		assert_eq!((s.profiles.len(), s.unsaved()), (3, 0));
		s.apply(Action::SelectProfile(1));
		s.apply(Action::AskPutAway);
		s.apply(Action::Answer(0));
		assert_eq!(s.can_put_back().len(), 1);
		s.apply(Action::PutBack(0));
		assert_eq!((s.profiles.len(), s.can_put_back().len()), (3, 0));
		assert_eq!(s.current_profile().unwrap().id, "phone");
	}

	#[test]
	fn iphone_routes_preserve_ports_and_expression_selection() {
		for locale in ["ja-JP", "en-US"] {
			let mut s = AppState::preview_sample(Tab::Sources, ThemePreference::System, locale);
			s.show_sample(0);
			s.selected_profile = 1;
			assert_eq!(s.field_value(FieldId::PhoneAddress), "0.0.0.0:49983");
			s.apply(Action::PickEngine(Engine::App));
			assert_eq!(s.field_value(FieldId::AppAddress), "0.0.0.0:39539");
			s.profiles[1].set(&[RUN, "vmcReceiveListenAddr"], "127.0.0.1:39540");
			s.apply(Action::ExpressionOnly);
			let saved = s.profiles[1].profile().unwrap();
			s.profiles[1] = Source::from_saved(saved);
			assert_eq!(s.profiles[1].engine(), Engine::App);
			assert!(s.profiles[1].expression_only());
			for key in ["torsoEnabled", "legsEnabled", "feetEnabled"] {
				assert_eq!(s.profiles[1].flag(&[RUN, MOD, key]), Some(false));
			}
			let parts = s.profiles[1].uses();
			assert!(parts.face && !parts.head && !parts.hands && !parts.arms);
			s.apply(Action::PickEngine(Engine::Phone));
			assert_eq!(s.profiles[1].text(&[RUN, "engine"]), "ifacialmocap");
			assert_eq!(s.field_value(FieldId::PhoneAddress), "0.0.0.0:49983");
			s.apply(Action::PickEngine(Engine::App));
			assert_eq!(s.profiles[1].text(&[RUN, "engine"]), "vmc");
			assert_eq!(s.field_value(FieldId::AppAddress), "127.0.0.1:39540");
			let hint = s.i18n.format(Msg::AppHow, &[("port", "39540")]);
			assert!(hint.contains("Sub Send Motion") && hint.contains("39540"));
		}
	}

	#[test]
	fn a_wrong_address_is_never_written() {
		let mut s = AppState::preview_sample(Tab::Sources, ThemePreference::System, "ja-JP");
		s.apply(Action::FocusField(FieldId::VmcTarget));
		if let Some((_, field)) = &mut s.active_field {
			field.insert("x").unwrap();
		}
		s.commit_active_field();
		assert_eq!(s.field_value(FieldId::VmcTarget), "127.0.0.1:39539");
		assert!(s.status_banner.is_some());
	}

	#[test]
	fn the_shutter_offers_only_what_the_camera_can_do() {
		let mut s = AppState::preview_sample(Tab::Sources, ThemePreference::System, "ja-JP");
		let choices = |s: &AppState| s.shutter_choices(s.current_profile().unwrap());
		let id = s.camera_id(s.current_profile().unwrap()).to_string();
		assert_eq!(choices(&s), [-6, -7, -8, -9]);
		s.apply(Action::PickShutter(2));
		let picked = |s: &AppState| {
			s.current_profile()
				.unwrap()
				.profile()
				.unwrap()
				.runtime_selection
				.unwrap()
				.camera_exposure
		};
		assert_eq!(picked(&s), Some(-7));
		let c = s.capturers[0].clone();
		assert!(s.camera_advice(&c, CameraNotice::Blurred).len() > s.i18n.tr(Msg::CameraBlurred).len());
		// 選べないカメラに替えても、残った設定はやめられる。
		s.shutters.remove(&id);
		assert_eq!(choices(&s), [-7]);
		s.apply(Action::PickShutter(0));
		assert_eq!((picked(&s), choices(&s).len()), (None, 0));
	}

	#[test]
	fn a_recorded_motion_becomes_an_input_of_its_own() {
		let dir = tempfile::tempdir().unwrap();
		let mut s = on_disk(dir.path());
		let mut view = AppState::preview_sample(Tab::Home, ThemePreference::System, "ja-JP").capturers[0].clone();
		view.profile_id = s.profiles[0].id.clone();
		let (id, count) = (view.id, s.profiles.len());
		s.capturers = vec![view.clone()];
		s.wanted = vec![view.profile_id.clone()];
		s.profiles[0].set(&[RUN, MOD, "mirrorMode"], "mirror");

		// やめれば、何も残らない。
		s.apply(Action::Record(id));
		s.apply(Action::CancelPose);
		s.tick(Instant::now() + s.settings.pose_delay);
		assert!(!s.pending_cmds.iter().any(|c| matches!(c, BackendCmd::BeginRecording { .. })));

		s.apply(Action::Record(id));
		assert_eq!(s.tab, Tab::Home);
		s.tick(Instant::now() + s.settings.pose_delay);
		assert!(matches!(s.pending_cmds.pop(), Some(BackendCmd::BeginRecording { id: asked, as_sent: true }) if asked == id));
		let path = dir.path().join("a.unmotion");
		let write = |as_sent| {
			let file = std::fs::File::create(&path).unwrap();
			un_motion_record::clip::ClipWriter::new(file, as_sent).unwrap().finish().unwrap();
		};
		write(true);
		s.handle_backend_event(BackendEvent::Notice(Notice::RecordingBegun(id, Some(path.clone()))));
		// 録り始めてすぐは、まだ知らせに出ていない。
		s.handle_backend_event(BackendEvent::CapturersUpdated(vec![view.clone()]));
		assert!(s.recording.is_some());
		s.apply(Action::EndRecording);
		assert!(matches!(s.pending_cmds.pop(), Some(BackendCmd::EndRecording { id: asked }) if asked == id));
		s.handle_backend_event(BackendEvent::Notice(Notice::RecordingEnded(id)));
		s.handle_backend_event(BackendEvent::Notice(Notice::RecordingEnded(id)));
		assert_eq!((s.profiles.len(), s.selected_profile), (count + 1, count));
		let new = s.current_profile().unwrap();
		assert!(new.recorded() && !new.sees() && !new.dirty() && s.sky.calibration.is_none());
		// 送った通りの動きには、鏡写しを重ねない。届け先は引き継ぐ。
		assert_eq!(new.text(&[RUN, MOD, "mirrorMode"]), "");
		assert_eq!(new.targets(), s.profiles[0].targets());
		assert_eq!(new.text(&[PIPE, "inputPath"]), path.display().to_string());
		assert!(s.pending_cmds.iter().any(|c| matches!(c, BackendCmd::ReadClip(_))));

		// ほかのアプリの形では、使う所だけを書く。
		s.edit(|p| p.set(&CLIP_START, 1.5));
		s.export_clip(path.clone(), PathBuf::from("out.vrma"));
		assert!(matches!(
			s.pending_cmds.pop(),
			Some(BackendCmd::ExportClip {
				part: (1_500_000_000, None),
				..
			})
		));
		s.edit(|p| p.remove(&CLIP_START));

		// 使う所を決める。長さを超える物や、逆さの物は受けない。
		s.handle_backend_event(BackendEvent::Clip(
			path.display().to_string(),
			Some(ClipInfo {
				seconds: 12.04,
				as_sent: true,
			}),
		));
		assert_eq!(
			(s.field_value(FieldId::ClipStart), s.field_value(FieldId::ClipEnd)),
			("0".into(), "12".into())
		);
		s.set_clip_range(false, "8.5");
		s.set_clip_range(true, "9");
		s.set_clip_range(true, "x");
		s.set_clip_range(true, "2");
		assert_eq!(
			(s.field_value(FieldId::ClipStart), s.field_value(FieldId::ClipEnd)),
			("2".into(), "8.5".into())
		);
		s.set_clip_range(false, "");
		assert_eq!(s.current_profile().unwrap().number(&CLIP_END), None);

		// 録っている途中で入力が止まっても、そこまでが残る。
		write(false);
		s.apply(Action::ToggleRecordAsSent);
		assert!(!Settings::load(s.settings.path.clone().unwrap()).0.record_as_sent);
		s.recording = Some(Recording {
			capturer: id,
			profile_id: view.profile_id.clone(),
			path: path.clone(),
			since: Instant::now() - RECORDING_SEEN,
		});
		s.handle_backend_event(BackendEvent::CapturersUpdated(Vec::new()));
		assert_eq!((s.recording.is_none(), s.profiles.len()), (true, count + 2));
		assert_eq!(s.current_profile().unwrap().text(&[RUN, MOD, "mirrorMode"]), "mirror");

		// 1 回だけの再生は、終わったら止める。
		view.finished = true;
		s.wanted = vec![view.profile_id.clone()];
		s.pending_cmds.clear();
		s.handle_backend_event(BackendEvent::CapturersUpdated(vec![view.clone()]));
		s.handle_backend_event(BackendEvent::CapturersUpdated(vec![view]));
		assert_eq!(
			s.pending_cmds
				.iter()
				.filter(|c| matches!(c, BackendCmd::StopCapturer { .. }))
				.count(),
			1
		);
		assert!(s.wanted.is_empty());
	}

	#[test]
	fn the_code_for_other_pcs_is_made_once_and_reaches_running_inputs() {
		let dir = tempfile::tempdir().unwrap();
		let mut s = on_disk(dir.path());
		let saved = || std::fs::read_to_string(dir.path().join("settings.toml")).unwrap_or_default();
		s.apply(Action::LaunchProfile(0));
		assert!(s.settings.lan_code.is_empty());
		s.apply(Action::ToggleLan);
		let code = s.settings.lan_code.clone();
		assert!(saved().contains(&code) && lan_code::parse(&code).is_some());
		// 入力の設定は人に渡しうるので、合言葉を書かない。
		assert!(!serde_json::to_string(&s.profiles[0].profile().unwrap()).unwrap().contains(&code));
		s.apply(Action::ToggleLan);
		s.apply(Action::ToggleLan);
		assert_eq!(s.settings.lan_code, code);
		s.apply(Action::CopyCode);
		assert_eq!(s.to_copy.take(), Some(code.clone()));
		// ほかの画面へ移ったら、伏せ直す。
		s.apply(Action::ShowCode);
		assert!(s.code_shown);
		s.apply(Action::Tab(Tab::Home));
		assert!(!s.code_shown);

		let mut view = AppState::preview_sample(Tab::Home, ThemePreference::System, "ja-JP").capturers[0].clone();
		view.profile_id = s.profiles[0].id.clone();
		s.capturers = vec![view];
		let mut enter = |text: &str| {
			s.pending_cmds.clear();
			s.focus_field(FieldId::LanCode);
			s.active_field.as_mut().unwrap().1.insert(text).unwrap();
			s.commit_active_field();
			let told = s.pending_cmds.iter().any(|c| matches!(c, BackendCmd::TryProfile(_)));
			(s.settings.lan_code.clone(), told)
		};
		assert_eq!(enter("ABCD"), (code, false));
		assert_eq!(enter("abcd efgh jkmn"), ("ABCD-EFGH-JKMN".into(), true));
		assert!(saved().contains("ABCD-EFGH-JKMN"));
		s.apply(Action::AskNewCode);
		s.apply(Action::Answer(2));
		assert_eq!(s.settings.lan_code, "ABCD-EFGH-JKMN");
		s.apply(Action::AskNewCode);
		s.apply(Action::Answer(0));
		assert_ne!(s.settings.lan_code, "ABCD-EFGH-JKMN");
	}

	#[test]
	fn the_camera_is_never_asked_for_a_speed_it_cannot_give() {
		let mut s = AppState::preview_sample(Tab::Sources, ThemePreference::System, "ja-JP");
		s.apply(Action::PickSize(0));
		s.apply(Action::PickRate(3));
		let fps = |s: &AppState| s.current_profile().unwrap().number(&[PIPE, "inputFps"]);
		assert_eq!(
			(fps(&s), s.current_profile().unwrap().text(&[PIPE, "inputPixelFormat"])),
			(Some(90.), "MJPG")
		);
		s.apply(Action::PickSize(1));
		assert_eq!(fps(&s), Some(60.));
		s.apply(Action::PickRate(0));
		assert_eq!(fps(&s), None);
	}
}
