#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod backend;
mod i18n;
mod icons;
mod knobs;
mod leash;
mod single;
mod sky;
mod sound;
mod source;
mod state;
mod theme;
mod tray;
mod ui;
mod unpm_guard;

use crate::theme::ThemePreference;
use backend::{AppEvent, BackendCmd, BackendEvent, Watch, spawn_backend};
use state::{Action, AppState, LogLevel, Tab};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use tray::TrayController;
use ui::FontSet;
use unuit::Bounds;
use unuit_ui::software::{FontArc, FontRole, Fonts};
use unuit_ui::{Clipboard as _, Key as FieldKey, Motion as FieldMotion, Reply, SystemClipboard, Transfer};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, Icon as WindowIcon, Theme as WinitTheme, UserAttentionType, Window, WindowId};

/// 窓を真ん中へ移す時の長さ。ぱっと飛ばさず、どこへ行ったかを目で追えるようにする。
const GLIDE: Duration = Duration::from_millis(350);

/// 元の場所を離れている窓。
struct Away {
	home: PhysicalPosition<i32>,
	from: PhysicalPosition<i32>,
	to: PhysicalPosition<i32>,
	since: Instant,
	/// 移り終えた。
	still: bool,
}

fn load_font_set() -> Result<FontSet, String> {
	let load_path = |p: &Path| -> Option<FontArc> {
		let bytes = std::fs::read(p).ok()?;
		FontArc::try_from_vec(bytes).ok()
	};

	#[cfg(windows)]
	{
		let windir = PathBuf::from(std::env::var_os("WINDIR").ok_or("missing WINDIR")?).join("Fonts");
		let reg_latin = ["segoeui.ttf", "arial.ttf"].into_iter().find_map(|f| load_path(&windir.join(f)));
		let bold_latin = ["segoeuib.ttf", "arialbd.ttf"].into_iter().find_map(|f| load_path(&windir.join(f)));
		let reg_ja = ["YuGothM.ttc", "meiryo.ttc", "msgothic.ttc"]
			.into_iter()
			.find_map(|f| load_path(&windir.join(f)));
		let bold_ja = ["YuGothB.ttc", "meiryob.ttc", "meiryo.ttc", "YuGothM.ttc"]
			.into_iter()
			.find_map(|f| load_path(&windir.join(f)));

		let mut regular = match reg_latin.clone() {
			Some(f) => Fonts::new(f),
			None => Fonts::system().map_err(|e| format!("load system fonts: {e}"))?,
		};
		let has_japanese = if let Some(ja) = reg_ja.clone() {
			regular.add_fallback(ja);
			true
		} else {
			regular.ensure_japanese().is_ok()
		};
		regular.tabular_digits(true);

		let mut bold = match bold_latin.or(reg_latin) {
			Some(f) => Fonts::new(f),
			None => Fonts::system().map_err(|e| format!("load bold fallback fonts: {e}"))?,
		};
		if let Some(ja) = bold_ja.or(reg_ja) {
			bold.add_fallback(ja);
		} else {
			let _ = bold.ensure_japanese();
		}
		bold.tabular_digits(true);

		let mut display = match load_path(&windir.join("yumindb.ttf")).or_else(|| load_path(&windir.join("BIZ-UDMinchoM.ttc"))) {
			Some(f) => Fonts::new(f),
			None => Fonts::system().map_err(|e| format!("load heading fonts: {e}"))?,
		};
		let _ = display.ensure_japanese();

		regular.set_role(FontRole::Strong, bold);
		regular.set_role(FontRole::Heading, display);
		Ok(FontSet {
			fonts: regular,
			backdrop: Default::default(),
			has_japanese,
		})
	}

	#[cfg(not(windows))]
	{
		let mut regular = Fonts::system().map_err(|e| format!("load system fonts: {e}"))?;
		let has_japanese = regular.missing("あ日本語").is_none();
		regular.tabular_digits(true);
		let mut bold = Fonts::system().map_err(|e| format!("load bold fonts: {e}"))?;
		bold.tabular_digits(true);
		let display = Fonts::system().map_err(|e| format!("load heading fonts: {e}"))?;
		regular.set_role(FontRole::Strong, bold);
		regular.set_role(FontRole::Heading, display);
		Ok(FontSet {
			fonts: regular,
			backdrop: Default::default(),
			has_japanese,
		})
	}
}

fn save_rgb_png(path: &Path, pixels: &[u32], width: usize, height: usize) -> Result<(), String> {
	if let Some(parent) = path.parent() {
		std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
	}
	let file = std::fs::File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?;
	let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width as u32, height as u32);
	encoder.set_color(png::ColorType::Rgb);
	encoder.set_depth(png::BitDepth::Eight);
	let mut writer = encoder.write_header().map_err(|e| format!("png header: {e}"))?;
	let mut rgb = Vec::with_capacity(width * height * 3);
	for &px in pixels {
		rgb.push(((px >> 16) & 255) as u8);
		rgb.push(((px >> 8) & 255) as u8);
		rgb.push((px & 255) as u8);
	}
	writer.write_image_data(&rgb).map_err(|e| format!("png data: {e}"))?;
	Ok(())
}

/// 画面の見本を画像にする。説明書や見た目の確認に使う。
fn render_screens(out_dir: &Path, shots: &[(&str, Tab, ThemePreference, &str, fn(&mut AppState))]) -> Result<(), String> {
	let mut fonts = load_font_set()?;
	let mut buf = Vec::new();
	for (name, tab, theme, locale, set) in shots {
		let full_input = ["source-waidayo", "source-phone", "source-input"].iter().any(|prefix| name.starts_with(prefix));
		let (w, h) = (1360usize, if full_input { 1024usize } else { 820usize });
		buf.resize(w * h, 0u32);
		let mut state = AppState::preview_sample(*tab, theme.clone(), locale);
		set(&mut state);
		ui::render(&mut buf, w, h, 1.0, &mut fonts, &state, false);
		save_rgb_png(&out_dir.join(name), &buf, w, h)?;
		println!("Saved {}", out_dir.join(name).display());
	}
	Ok(())
}

fn preview_waidayo(s: &mut AppState) {
	s.show_sample(0);
	s.selected_profile = 1;
	s.apply(state::Action::PickEngine(source::Engine::App));
	s.profiles[1] = source::Source::from_saved(s.profiles[1].profile().expect("valid VMC sample"));
}

fn render_preview_screenshots(out_dir: &Path) -> Result<(), String> {
	use ThemePreference::{AnnularEclipse as Annular, LunarEclipse as Lunar, MidnightSun as Sun};
	use knobs::Section;
	use state::{Ask, Pref};
	render_screens(
		out_dir,
		&[
			("sky-asleep.png", Tab::Home, Annular, "ja-JP", |s| s.show_sample(0)),
			("sky-one.png", Tab::Home, Annular, "ja-JP", |s| s.show_sample(1)),
			("sky-two.png", Tab::Home, Lunar, "ja-JP", |s| s.show_sample(2)),
			("sky-one-sun-en.png", Tab::Home, Sun, "en-US", |s| s.show_sample(1)),
			("source-input.png", Tab::Sources, Annular, "ja-JP", |s| s.show_sample(1)),
			("source-input-en.png", Tab::Sources, Annular, "en-US", |s| s.show_sample(1)),
			("source-parts.png", Tab::Sources, Annular, "ja-JP", |s| {
				s.show_sample(1);
				s.section = Section::Parts;
			}),
			("source-moves.png", Tab::Sources, Annular, "ja-JP", |s| {
				s.show_sample(1);
				s.section = Section::Moves;
			}),
			("source-targets.png", Tab::Sources, Annular, "ja-JP", |s| {
				s.show_sample(1);
				s.section = Section::Targets;
			}),
			("source-targets-legacy.png", Tab::Sources, Lunar, "ja-JP", |s| {
				s.show_sample(0);
				s.section = Section::Targets;
				let p = &mut s.profiles[s.selected_profile];
				p.set(&[source::RUN, "zenohPlainTcpPort"], 47447);
				*p = source::Source::from_saved(p.profile().expect("legacy preview"));
			}),
			("source-targets-en.png", Tab::Sources, Sun, "en-US", |s| {
				s.show_sample(1);
				s.section = Section::Targets;
			}),
			("source-phone.png", Tab::Sources, Lunar, "ja-JP", |s| {
				s.show_sample(0);
				s.selected_profile = 1;
			}),
			("source-waidayo.png", Tab::Sources, Lunar, "ja-JP", preview_waidayo),
			("source-waidayo-en.png", Tab::Sources, Lunar, "en-US", preview_waidayo),
			("source-phone-en.png", Tab::Sources, Lunar, "en-US", |s| {
				s.show_sample(0);
				s.selected_profile = 1;
			}),
			("ask-away.png", Tab::Sources, Annular, "ja-JP", |s| s.ask = Some(Ask::PutAway(1))),
			("settings-look.png", Tab::Settings, Lunar, "ja-JP", |_| {}),
			("settings-start.png", Tab::Settings, Annular, "ja-JP", |s| {
				s.pref = Pref::Start;
				s.settings.system_tray_enabled = true;
			}),
			("settings-tools.png", Tab::Settings, Annular, "ja-JP", |s| s.pref = Pref::Tools),
			("settings-records.png", Tab::Settings, Annular, "ja-JP", |s| s.pref = Pref::Records),
			("settings-about-en.png", Tab::Settings, Sun, "en-US", |s| s.pref = Pref::About),
		],
	)
}

#[cfg(windows)]
fn show_guard_error(title: &str, body: &str) {
	#[link(name = "user32")]
	unsafe extern "system" {
		fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, kind: u32) -> i32;
	}
	let text: Vec<u16> = body.encode_utf16().chain(Some(0)).collect();
	let caption: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
	// SAFETY: both UTF-16 buffers are NUL-terminated and live during the modal call.
	unsafe {
		MessageBoxW(0, text.as_ptr(), caption.as_ptr(), 0x10);
	}
}

struct ShellApp {
	window: Option<Arc<Window>>,
	surface: Option<softbuffer::Surface<Arc<Window>, Arc<Window>>>,
	fonts: FontSet,
	state: AppState,
	backend: mpsc::Sender<BackendCmd>,
	tray: TrayController,
	hits: Vec<(Action, Bounds)>,
	max_scroll: f32,
	list_rect: Option<Bounds>,
	list_max: f32,
	/// つまんでいるスライダーと、その溝の場所。
	sliding: Option<(usize, Bounds)>,
	clipboard: SystemClipboard,
	cursor: (f32, f32),
	scale: f32,
	mods: ModifiersState,
	last_dark: Option<bool>,
	watch: Watch,
	watching: bool,
	/// 視線を測る間だけ、元の場所を離れている。
	away: Option<Away>,
	/// 姿のほかにも変わった所がある。
	changed: bool,
}

impl ShellApp {
	fn hit_test(&self, x: f32, y: f32) -> Option<Action> {
		self.hits.iter().rev().find(|(_, b)| b.contains(x, y)).map(|(a, _)| *a)
	}

	fn flush_backend_cmds(&mut self) {
		if let Some(text) = self.state.to_copy.take()
			&& self.clipboard.write(&text).is_err()
		{
			self.state.copy_failed();
		}
		for cmd in std::mem::take(&mut self.state.pending_cmds) {
			let _ = self.backend.send(cmd);
		}
	}

	/// うさぎが見えている間だけ、姿を読む。
	fn sync_watch(&mut self) {
		let shown = self
			.window
			.as_ref()
			.is_some_and(|w| w.is_visible() != Some(false) && w.is_minimized() != Some(true));
		let want = shown
			&& match self.state.tab {
				Tab::Home => true,
				Tab::Sources => self.state.running(self.state.selected_profile).is_some(),
				Tab::Settings => false,
			};
		if want != self.watching {
			self.watching = want;
			self.watch.show(want);
		}
	}

	fn slide_to_cursor(&mut self) {
		let Some((knob, track)) = self.sliding else { return };
		self.state.slide(knob, (self.cursor.0 - track.x) / track.w);
		self.flush_backend_cmds();
		if let Some(w) = &self.window {
			w.request_redraw();
		}
	}

	fn move_focus(&mut self, back: bool) {
		let mut order: Vec<Action> = Vec::new();
		for (action, _) in &self.hits {
			if !order.contains(action) {
				order.push(*action);
			}
		}
		if order.is_empty() {
			return;
		}
		let at = self.state.focused.and_then(|f| order.iter().position(|a| *a == f));
		let next = match (at, back) {
			(Some(i), false) => (i + 1) % order.len(),
			(Some(i), true) => (i + order.len() - 1) % order.len(),
			(None, false) => 0,
			(None, true) => order.len() - 1,
		};
		self.state.focused = Some(order[next]);
	}

	fn sync_ime(&self) {
		if let Some(w) = &self.window {
			w.set_ime_allowed(self.state.active_field.is_some());
		}
	}

	fn show_window(&self) {
		if let Some(w) = &self.window {
			w.set_visible(true);
			w.set_minimized(false);
			w.focus_window();
			w.request_redraw();
		}
	}

	/// 窓を見ていない人にも、止まったことを伝える。前には出さない。ゲームや配信の邪魔になる。
	fn alert(&mut self) {
		if let Some(sound) = self.state.sound.take() {
			sound::play(sound);
		}
		let (Some(text), Some(w)) = (self.state.alarm.take(), &self.window) else {
			return;
		};
		if w.has_focus() {
			return;
		}
		self.tray.notify(&text);
		w.request_user_attention(Some(UserAttentionType::Critical));
	}

	/// 視線を測る間だけ、窓を画面の真ん中へ移す。次に動かす時刻を返す。
	fn keep_centered(&mut self, now: Instant) -> Option<Instant> {
		let w = self.window.as_ref()?;
		let wanted = self.state.sky.calibration.is_some_and(sky::Calibration::wants_center);
		if wanted && self.away.is_none() && !self.state.sky.centered && !w.is_maximized() && w.is_minimized() != Some(true) {
			let home = w.outer_position().ok()?;
			let (screen, size) = (w.current_monitor()?, w.outer_size());
			let middle = |at: i32, room: u32, len: u32| at + (room as i32 - len as i32).max(0) / 2;
			let (at, room) = (screen.position(), screen.size());
			let to = (middle(at.x, room.width, size.width), middle(at.y, room.height, size.height)).into();
			self.away = Some(Away {
				home,
				from: home,
				to,
				since: now,
				still: false,
			});
			self.state.sky.centered = true;
		}
		if !wanted && self.state.sky.centered {
			self.state.sky.centered = false;
			// 測る間に自分で動かした窓は、そこに置いておく。
			let here = w.outer_position().ok()?;
			self.away = self.away.take().filter(|a| !a.still || here == a.to).map(|a| Away {
				from: here,
				to: a.home,
				since: now,
				still: false,
				..a
			});
		}
		let a = self.away.as_mut().filter(|a| !a.still)?;
		let t = (now.duration_since(a.since).as_secs_f32() / GLIDE.as_secs_f32()).min(1.);
		let ease = 1. - (1. - t).powi(3);
		let at = |from: i32, to: i32| from + ((to - from) as f32 * ease).round() as i32;
		w.set_outer_position(PhysicalPosition::new(at(a.from.x, a.to.x), at(a.from.y, a.to.y)));
		if t < 1. {
			return Some(now + Duration::from_millis(8));
		}
		a.still = true;
		if !wanted {
			self.away = None;
		}
		None
	}

	fn save_placement(&mut self) {
		if let Some(w) = &self.window {
			if w.is_minimized() == Some(true) || w.is_maximized() {
				return;
			}
			let sz = w.inner_size();
			let lw = (sz.width as f32 / self.scale).round().max(0.) as u32;
			let lh = (sz.height as f32 / self.scale).round().max(0.) as u32;
			let mut pos = w.outer_position().ok();
			// 測る途中で閉じても、次は元の場所に開く。
			if let Some(a) = self.away.as_ref().filter(|a| !a.still || pos == Some(a.to)) {
				pos = Some(a.home);
			}
			let pos = pos.map(|p| (p.x, p.y));
			self.state.persist_window_placement(pos, (lw, lh));
		}
	}

	fn request_exit(&mut self, event_loop: &ActiveEventLoop) {
		if !self.state.exit_now {
			self.state.leave();
		}
		// 保存していない変更があれば、窓を見せてたずねる。
		if !self.state.exit_now {
			self.show_window();
			// UNPM が待っていれば、すぐには閉じないと伝える。答えて閉じれば、更新は続く。
			if let Err(error) = un_packagemanager::decline_close() {
				self.state.log(LogLevel::Warn, format!("UNPM: {error}"));
			}
			return;
		}
		self.save_placement();
		let _ = self.backend.send(BackendCmd::Shutdown);
		if let Some(w) = &self.window {
			w.set_visible(false);
		}
		event_loop.exit();
	}

	fn paint(&mut self) {
		let (Some(win), Some(surface)) = (&self.window, &mut self.surface) else {
			return;
		};
		let dark = self.state.palette().is_dark;
		if self.last_dark != Some(dark) {
			win.set_theme(Some(if dark { WinitTheme::Dark } else { WinitTheme::Light }));
			self.last_dark = Some(dark);
		}
		self.tray
			.sync(self.state.settings.system_tray_enabled, self.state.brand.as_ref(), &self.state.i18n);
		let size = win.inner_size();
		if size.width == 0 || size.height == 0 {
			return;
		}
		let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
			return;
		};
		if surface.resize(w, h).is_err() {
			return;
		}
		let Ok(mut buffer) = surface.buffer_mut() else {
			return;
		};
		let out = ui::render(
			&mut buffer,
			size.width as usize,
			size.height as usize,
			self.scale,
			&mut self.fonts,
			&self.state,
			!self.changed,
		);
		self.changed = false;
		self.hits = out.hits;
		self.max_scroll = out.max_scroll;
		(self.list_rect, self.list_max) = (out.list_rect, out.list_max);
		if let Some(c) = out.caret {
			win.set_ime_cursor_area(
				winit::dpi::PhysicalPosition::new(c.x * self.scale, c.y * self.scale),
				winit::dpi::PhysicalSize::new(c.w * self.scale, c.h * self.scale),
			);
		}
		let cur = self.state.current_scroll();
		if cur > self.max_scroll {
			self.state.set_current_scroll(self.max_scroll);
		}
		let list = &mut self.state.list_scroll[AppState::tab_index(self.state.tab)];
		*list = list.min(self.list_max);
		let _ = buffer.present();
	}
}

fn window_title(version: &str) -> String {
	format!("U.N. Motion - {version}")
}

impl ApplicationHandler<AppEvent> for ShellApp {
	fn resumed(&mut self, event_loop: &ActiveEventLoop) {
		if self.window.is_some() {
			return;
		}
		let title = window_title(&self.state.version);
		let start_visible = !(self.state.settings.system_tray_enabled && self.state.settings.start_minimized_to_tray);
		let init_w = self.state.settings.window_size.map_or(1360, |s| s.0).max(980) as f64;
		let init_h = self.state.settings.window_size.map_or(820, |s| s.1).max(640) as f64;
		let mut attrs = Window::default_attributes()
			.with_title(title)
			.with_visible(start_visible)
			.with_inner_size(winit::dpi::LogicalSize::new(init_w, init_h))
			.with_min_inner_size(winit::dpi::LogicalSize::new(980.0, 640.0));
		if let Some((wx, wy)) = self.state.settings.window_pos
			&& wx > -10000
			&& wy > -10000
			&& wx < 20000
			&& wy < 20000
		{
			attrs = attrs.with_position(winit::dpi::PhysicalPosition::new(wx, wy));
		}
		if let Some(brand) = &self.state.brand
			&& let Ok(icon) = WindowIcon::from_rgba(brand.rgba.clone(), brand.width as u32, brand.height as u32)
		{
			attrs = attrs.with_window_icon(Some(icon));
		}
		let window = Arc::new(event_loop.create_window(attrs).expect("create window"));
		// Safe OS theme detection via winit (no Win32 unsafe calls).
		if let Some(wt) = window.theme() {
			self.state.os_dark = Some(wt == WinitTheme::Dark);
		}
		let dark = self.state.palette().is_dark;
		window.set_theme(Some(if dark { WinitTheme::Dark } else { WinitTheme::Light }));
		let context = softbuffer::Context::new(window.clone()).expect("create softbuffer context");
		let surface = softbuffer::Surface::new(&context, window.clone()).expect("create softbuffer surface");
		self.scale = window.scale_factor() as f32;
		self.last_dark = Some(dark);
		self.window = Some(window.clone());
		self.surface = Some(surface);
		self.tray
			.sync(self.state.settings.system_tray_enabled, self.state.brand.as_ref(), &self.state.i18n);
		self.flush_backend_cmds();
		window.request_redraw();
	}

	fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
		if self.state.exit_now {
			self.request_exit(event_loop);
			return;
		}
		self.sync_watch();
		self.tray.warn(self.state.trouble(), self.state.brand.as_ref());
		let shown = self.state.status_banner.is_some();
		let now = Instant::now();
		let moving = self.keep_centered(now);
		let next = self.state.tick(now).into_iter().chain(moving).min();
		self.flush_backend_cmds();
		if (self.state.sky.calibration.is_some() || shown && self.state.status_banner.is_none())
			&& let Some(w) = &self.window
		{
			self.changed = true;
			w.request_redraw();
		}
		event_loop.set_control_flow(next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
	}

	fn user_event(&mut self, event_loop: &ActiveEventLoop, event: AppEvent) {
		match event {
			AppEvent::Backend(ev) => {
				let moved_only = matches!(ev, BackendEvent::Figures(_));
				if moved_only && !self.watching {
					return;
				}
				self.changed |= !moved_only;
				self.state.handle_backend_event(ev);
				self.alert();
				self.flush_backend_cmds();
				if let Some(w) = &self.window {
					w.request_redraw();
				}
			}
			AppEvent::TrayShow => self.show_window(),
			AppEvent::TrayStopAll => {
				self.state.stop_all();
				self.flush_backend_cmds();
			}
			AppEvent::Quit => self.request_exit(event_loop),
		}
	}

	fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
		self.changed |= !matches!(event, WindowEvent::RedrawRequested);
		match event {
			WindowEvent::CloseRequested => {
				if self.state.settings.system_tray_enabled
					&& self.state.settings.close_to_tray_while_running
					&& !self.state.capturers.is_empty()
				{
					if let Some(w) = &self.window {
						w.set_visible(false);
					}
				} else {
					self.request_exit(event_loop);
				}
			}
			WindowEvent::ThemeChanged(wt) => {
				self.state.os_dark = Some(wt == WinitTheme::Dark);
				if let Some(w) = &self.window {
					w.request_redraw();
				}
			}
			WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
			WindowEvent::Resized(_) => {
				if let Some(w) = &self.window {
					if self.state.settings.system_tray_enabled && self.state.settings.minimize_to_tray && w.is_minimized() == Some(true) {
						w.set_visible(false);
					} else {
						w.request_redraw();
					}
				}
			}
			WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
				self.scale = scale_factor as f32;
				if let Some(w) = &self.window {
					w.request_redraw();
				}
			}
			WindowEvent::RedrawRequested => self.paint(),
			WindowEvent::CursorMoved { position, .. } => {
				self.cursor = (position.x as f32 / self.scale, position.y as f32 / self.scale);
				if self.sliding.is_some() {
					self.slide_to_cursor();
					return;
				}
				let hit = self.hit_test(self.cursor.0, self.cursor.1);
				if hit != self.state.hovered {
					self.state.hovered = hit;
					if let Some(w) = &self.window {
						w.set_cursor(match hit {
							Some(Action::FocusField(_)) => CursorIcon::Text,
							Some(_) => CursorIcon::Pointer,
							None => CursorIcon::Default,
						});
						w.request_redraw();
					}
				}
			}
			WindowEvent::CursorLeft { .. } => {
				if (self.state.hovered.take().is_some() || self.state.pressed.take().is_some())
					&& let Some(w) = &self.window
				{
					w.request_redraw();
				}
			}
			WindowEvent::MouseInput {
				state: btn_state,
				button: MouseButton::Left,
				..
			} => {
				let hit = self.hit_test(self.cursor.0, self.cursor.1);
				match btn_state {
					ElementState::Pressed => {
						self.state.pressed = hit;
						self.state.focused = None;
						if let Some(action @ Action::Slide(knob)) = hit
							&& let Some((_, track)) = self.hits.iter().rev().find(|(a, _)| *a == action)
						{
							self.state.commit_active_field();
							self.sliding = Some((knob, *track));
							self.slide_to_cursor();
						}
						if hit.is_none() && self.state.active_field.is_some() {
							self.state.commit_active_field();
							self.sync_ime();
							self.flush_backend_cmds();
						}
						if let Some(w) = &self.window {
							w.request_redraw();
						}
					}
					ElementState::Released => {
						self.sliding = None;
						let down = self.state.pressed.take();
						let mut dirty = down.is_some();
						if down.is_some()
							&& down == hit
							&& let Some(action) = hit
						{
							self.state.apply(action);
							self.sync_ime();
							self.flush_backend_cmds();
							dirty = true;
						}
						if dirty && let Some(w) = &self.window {
							w.request_redraw();
						}
					}
				}
			}
			WindowEvent::MouseWheel { delta, .. } => {
				let dy = match delta {
					MouseScrollDelta::LineDelta(_, y) => -y * 42.0,
					MouseScrollDelta::PixelDelta(pos) => -pos.y as f32 / self.scale,
				};
				if self.state.ask.is_some() {
					return;
				}
				if self.list_rect.is_some_and(|r| r.contains(self.cursor.0, self.cursor.1)) {
					let list = &mut self.state.list_scroll[AppState::tab_index(self.state.tab)];
					*list = (*list + dy).clamp(0., self.list_max);
					if let Some(w) = &self.window {
						w.request_redraw();
					}
					return;
				}
				let cur = self.state.current_scroll();
				let next = (cur + dy).clamp(0., self.max_scroll);
				if (next - cur).abs() > 0.5 {
					self.state.set_current_scroll(next);
					if let Some(w) = &self.window {
						w.request_redraw();
					}
				}
			}
			WindowEvent::Ime(ime) => {
				if let Some((_, ref mut field)) = self.state.active_field {
					match ime {
						Ime::Preedit(text, _) => {
							let _ = field.preedit(&text, None);
						}
						Ime::Commit(text) => {
							let _ = field.commit(&text);
						}
						_ => {}
					}
					if let Some(w) = &self.window {
						w.request_redraw();
					}
				}
			}
			WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
				// たずねている間は、答えだけを受け取る。
				if self.state.ask.is_some() {
					match &event.logical_key {
						Key::Named(NamedKey::Escape) => self.state.apply(Action::Answer(2)),
						Key::Named(NamedKey::Tab) => self.move_focus(self.mods.shift_key()),
						Key::Named(NamedKey::Enter | NamedKey::Space) => {
							if let Some(action) = self.state.focused.take() {
								self.state.apply(action);
							}
						}
						_ => {}
					}
					self.flush_backend_cmds();
					if let Some(w) = &self.window {
						w.request_redraw();
					}
					return;
				}
				if self.state.active_field.is_some() {
					let ctrl = self.mods.control_key();
					let shift = self.mods.shift_key();
					let mut commit = false;
					let mut dirty = false;
					if let Some((_, ref mut field)) = self.state.active_field {
						match &event.logical_key {
							Key::Named(NamedKey::Enter) | Key::Named(NamedKey::Escape) => {
								if !field.composing() {
									commit = true;
									dirty = true;
								}
							}
							Key::Named(NamedKey::Backspace) => dirty = field.key(FieldKey::Backspace, shift) == Reply::Changed,
							Key::Named(NamedKey::Delete) => dirty = field.key(FieldKey::Delete, shift) == Reply::Changed,
							Key::Named(NamedKey::ArrowLeft) => {
								field.key(FieldKey::Move(FieldMotion::Left), shift);
								dirty = true;
							}
							Key::Named(NamedKey::ArrowRight) => {
								field.key(FieldKey::Move(FieldMotion::Right), shift);
								dirty = true;
							}
							Key::Named(NamedKey::Home) => {
								field.key(FieldKey::Move(FieldMotion::Home), shift);
								dirty = true;
							}
							Key::Named(NamedKey::End) => {
								field.key(FieldKey::Move(FieldMotion::End), shift);
								dirty = true;
							}
							Key::Character(s) if ctrl && s.eq_ignore_ascii_case("a") => {
								field.key(FieldKey::SelectAll, false);
								dirty = true;
							}
							Key::Character(s) if ctrl && (s.eq_ignore_ascii_case("y") || shift && s.eq_ignore_ascii_case("z")) => {
								dirty = field.redo() == Reply::Changed;
							}
							Key::Character(s) if ctrl && s.eq_ignore_ascii_case("z") => {
								dirty = field.undo() == Reply::Changed;
							}
							Key::Character(s) if ctrl => {
								let transfer = match s.to_ascii_lowercase().as_str() {
									"c" => Some(Transfer::Copy),
									"x" => Some(Transfer::Cut),
									"v" => Some(Transfer::Paste),
									_ => None,
								};
								if let Some(transfer) = transfer {
									let _ = field.transfer(transfer, &mut self.clipboard);
									dirty = true;
								}
							}
							Key::Named(NamedKey::Space) => dirty = field.insert(" ").is_ok(),
							Key::Character(s) if !self.mods.alt_key() => {
								if let Ok(r) = field.insert(s.as_str()) {
									dirty = r == Reply::Changed;
								}
							}
							_ => {}
						}
					}
					if commit {
						self.state.commit_active_field();
						self.sync_ime();
						self.flush_backend_cmds();
					}
					if dirty && let Some(w) = &self.window {
						w.request_redraw();
					}
					return;
				}

				// Global shortcuts when not editing a text field.
				let mut dirty = true;
				match &event.logical_key {
					Key::Character(c) => match c.to_ascii_lowercase().as_str() {
						"1" => self.state.apply(Action::Tab(Tab::Home)),
						"2" => self.state.apply(Action::Tab(Tab::Sources)),
						"3" => self.state.apply(Action::Tab(Tab::Settings)),
						"s" if self.mods.control_key() && self.state.tab == Tab::Sources => self.state.apply(Action::Save),
						_ => dirty = false,
					},
					Key::Named(NamedKey::Tab) => self.move_focus(self.mods.shift_key()),
					Key::Named(key @ (NamedKey::ArrowLeft | NamedKey::ArrowRight))
						if matches!(self.state.focused, Some(Action::Slide(_))) =>
					{
						if let Some(Action::Slide(knob)) = self.state.focused {
							self.state.nudge(knob, if *key == NamedKey::ArrowLeft { -1. } else { 1. });
						}
					}
					Key::Named(NamedKey::Enter | NamedKey::Space) if self.state.focused.is_some() => {
						if let Some(action) = self.state.focused {
							self.state.apply(action);
							self.sync_ime();
						}
					}
					Key::Named(NamedKey::Escape) => {
						self.state.focused = None;
						self.state.apply(Action::DismissNote);
					}
					_ => dirty = false,
				}
				if dirty {
					self.flush_backend_cmds();
					if let Some(w) = &self.window {
						w.request_redraw();
					}
				}
			}
			_ => {}
		}
	}
}

fn main() {
	let args: Vec<String> = std::env::args().skip(1).collect();
	if let Some(idx) = args.iter().position(|a| a == "--preview-screenshot") {
		let dir = args.get(idx + 1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("preview"));
		if let Err(err) = render_preview_screenshots(&dir) {
			eprintln!("{err}");
			std::process::exit(1);
		}
		return;
	}
	// UNPM `.unpm-transaction` startup guard (fail-closed before reading settings or spawning renderers).
	match unpm_guard::check_current_exe() {
		unpm_guard::GuardStatus::Clear => {}
		unpm_guard::GuardStatus::Interrupted | unpm_guard::GuardStatus::CheckFailed(_) => {
			let i18n = i18n::I18n::new("system", true);
			let (title, body) = (i18n.tr(i18n::Msg::GuardBlockedTitle), i18n.tr(i18n::Msg::GuardBlockedBody));
			#[cfg(windows)]
			show_guard_error(title, body);
			eprintln!("{title}: {body}");
			std::process::exit(1);
		}
	}
	if single::show_existing(&window_title(env!("CARGO_PKG_VERSION"))) {
		return;
	}

	let fonts = load_font_set().expect("load fonts");
	let event_loop = EventLoop::<AppEvent>::with_user_event().build().expect("create event loop");
	let proxy = event_loop.create_proxy();
	let events = proxy.clone();
	let (backend, watch, worker) = spawn_backend(move |ev| {
		let _ = events.send_event(AppEvent::Backend(ev));
	});
	let mut state = AppState::live(fonts.has_japanese);
	let quit = proxy.clone();
	if let Err(error) = un_packagemanager::on_close_request(move || {
		let _ = quit.send_event(AppEvent::Quit);
	}) {
		state.log(LogLevel::Warn, format!("UNPM: {error}"));
	}
	let tray = TrayController::new(proxy);

	let mut app = ShellApp {
		window: None,
		surface: None,
		fonts,
		state,
		backend,
		tray,
		hits: Vec::new(),
		max_scroll: 0.,
		list_rect: None,
		list_max: 0.,
		sliding: None,
		clipboard: SystemClipboard::default(),
		cursor: (0., 0.),
		scale: 1.,
		mods: ModifiersState::empty(),
		last_dark: None,
		watch,
		watching: false,
		away: None,
		changed: true,
	};
	let _ = event_loop.run_app(&mut app);
	// 窓はもう見えない。動いている元を止め終えるまで待つ。先に終わると、カメラをつかんだまま残る。
	drop(app);
	let _ = worker.join();
}

#[cfg(test)]
mod timing {
	use super::*;

	/// 手で測る時だけ使う: cargo test --release -p un-motion -- --ignored --nocapture frame_cost
	#[test]
	#[ignore = "計測用"]
	fn frame_cost() {
		let mut fonts = load_font_set().unwrap();
		let (w, h) = (2040, 1230);
		let mut buf = vec![0u32; w * h];
		for count in [0, 1, 2] {
			let mut state = AppState::preview_sample(Tab::Home, ThemePreference::AnnularEclipse, "ja-JP");
			state.show_sample(count);
			for moved_only in [false, true] {
				ui::render(&mut buf, w, h, 1.5, &mut fonts, &state, moved_only);
				let started = Instant::now();
				for _ in 0..20 {
					ui::render(&mut buf, w, h, 1.5, &mut fonts, &state, moved_only);
				}
				println!("元 {count} / 姿だけ {moved_only}: {:.2} ms", started.elapsed().as_secs_f32() * 50.);
			}
		}
	}
}
