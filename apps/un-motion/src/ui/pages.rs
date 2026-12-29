//! 「動きの元」と「設定」— 左で選び、右で中身と次の一手を見る。U.N. Connect、U.N. Avatar と同じ形。

use super::{HEADER_H, Painter, Region};
use crate::i18n::Msg;
use crate::knobs::{self, EFFORT, KNOBS, Kind, SECTIONS, SMOOTH, Section};
use crate::source::{CLIP_REPEAT, Engine, MOD, PIPE, RUN};
use crate::state::{Action, Ask, Dot, FieldId, LanView, LogFilter, LogLevel, Pref, SettingToggle, ThemeOption, size_of};
use crate::theme::{AppKeyColor, ResolvedPalette, ThemeId, ThemePreference};
use un_motion_record::exchange;
use unuit::{Bounds, area};
use unuit_ui::software::{TextStyle, mix_rgb};

const MARGIN: f32 = 32.;
const ROW: f32 = 54.;
/// 読みやすい行の長さ。
const TEXT: f32 = 640.;

struct Page {
	list: Bounds,
	detail: Bounds,
}

fn open(ui: &mut Painter<'_>, fw: f32, fh: f32, title: &str, sub: &str) -> Page {
	ui.heading(area(MARGIN, HEADER_H + 14., fw - MARGIN * 2., 44.), 32., ui.p.text, title);
	ui.text(
		MARGIN + 1.,
		HEADER_H + 60.,
		fw - MARGIN * 2.,
		24.,
		15.,
		false,
		ui.p.text_secondary,
		sub,
	);
	let page = columns(fw, fh);
	ui.rect(
		area(page.list.right() + 16., page.list.y, 1., page.list.h),
		0.,
		ui.p.border,
		0.55,
		0.,
	);
	page
}

fn columns(fw: f32, fh: f32) -> Page {
	let top = HEADER_H + 108.;
	let height = (fh - top - 16.).max(120.);
	let list = area(MARGIN, top, if fw >= 1180. { 300. } else { 250. }, height);
	let x = list.right() + 34.;
	Page {
		list,
		detail: area(x, top, fw - MARGIN - x, height),
	}
}

enum Item<'a> {
	Head(&'a str),
	Row {
		action: Action,
		on: bool,
		dot: Option<Dot>,
		title: String,
		note: String,
	},
	Button(&'a str, Action),
}

fn list(ui: &mut Painter<'_>, b: Bounds, items: &[Item<'_>]) {
	let start = b.y - ui.state.list_scroll[crate::state::AppState::tab_index(ui.state.tab)];
	let mut y = start;
	ui.with_clip(b, |ui| {
		for item in items {
			match item {
				Item::Head(text) => {
					y += 14.;
					ui.text(b.x + 14., y, b.w - 20., 26., 13., true, ui.p.text_muted, text);
					y += 30.;
				}
				Item::Button(label, action) => {
					let w = ui.text_w(label, 13., true) + 36.;
					ui.key_button(area(b.x + 4., y + 8., w, 42.), label, *action, false);
					y += 58.;
				}
				Item::Row {
					action,
					on,
					dot,
					title,
					note,
				} => {
					let r = area(b.x, y, b.w - 6., ROW - 4.);
					if *on {
						ui.rect(r, 12., ui.p.card_selected, 0.95, 0.);
						ui.rect(area(r.x + 1., r.y + 13., 3., r.h - 26.), 1.5, ui.p.key_primary, 0.95, 0.);
					} else if ui.is_hot(*action) {
						ui.rect(r, 12., ui.p.card_hover, 0.55, 0.);
					}
					let mut x = r.x + 16.;
					if let Some(dot) = dot {
						draw_dot(ui, x + 4., r.y + r.h * 0.5, *dot);
						x += 20.;
					}
					let w = r.right() - x - 10.;
					if note.is_empty() {
						ui.text(x, r.y, w, r.h, 14., *on, ui.p.text, title);
					} else {
						ui.text(x, r.y + 5., w, 21., 14., *on, ui.p.text, title);
						ui.text(
							x,
							r.y + 26.,
							w,
							18.,
							12.,
							false,
							if *dot == Some(Dot::Need) { ui.p.warning } else { ui.p.text_muted },
							note,
						);
					}
					ui.hit(*action, r);
					y += ROW;
				}
			}
		}
	});
	ui.list = Some((Region { bounds: b }, (y - start - b.h).max(0.)));
}

/// 色だけに頼らず、塗り・輪・三角でも見分けられるようにする。
fn draw_dot(ui: &mut Painter<'_>, x: f32, y: f32, dot: Dot) {
	match dot {
		Dot::Good => ui.circle(x, y, 4.2, ui.p.live, 1., 0.),
		Dot::Off => ui.circle(x, y, 4., ui.p.text_muted, 1., 1.4),
		Dot::Need => {
			let c = ui.p.warning;
			ui.run_clipped(|k| k.polygon_alpha(&[[x, y - 5.4], [x + 5.6, y + 4.4], [x - 5.6, y + 4.4]], c, 1.));
		}
	}
}

/// 右側を上から順に置いていく筆。
struct Pen<'p, 'a> {
	ui: &'p mut Painter<'a>,
	x: f32,
	y: f32,
	w: f32,
}

impl Pen<'_, '_> {
	fn column(&self) -> f32 {
		self.w.min(TEXT)
	}

	fn gap(&mut self, h: f32) {
		self.y += h;
	}

	fn title(&mut self, text: &str) {
		self.ui.text(self.x, self.y, self.w, 32., 21., true, self.ui.p.text, text);
		self.y += 40.;
	}

	fn head(&mut self, text: &str) {
		self.y += 16.;
		self.ui.text(self.x, self.y, self.w, 24., 15., true, self.ui.p.text, text);
		self.y += 32.;
	}

	fn para(&mut self, text: &str) {
		self.lines(text, 13.5, self.ui.p.text_secondary, 4);
		self.y += 6.;
	}

	fn hint(&mut self, text: &str) {
		self.lines(text, 12.5, self.ui.p.text_muted, 3);
	}

	fn lines(&mut self, text: &str, size: f32, color: u32, max: usize) {
		let w = self.column();
		let style = TextStyle::new(size).line_height(22.).lines(max);
		self.y += self.ui.block(self.x, self.y, w, text, &style, color);
		self.y += 6.;
	}

	fn state(&mut self, dot: Dot, text: &str) {
		draw_dot(self.ui, self.x + 5., self.y + 12., dot);
		let color = if dot == Dot::Need { self.ui.p.warning } else { self.ui.p.text };
		self.ui.text(self.x + 20., self.y, self.w - 20., 24., 14., false, color, text);
		self.y += 32.;
	}

	/// 横に並ぶボタン。金は、次の一手の1つだけ。
	fn buttons(&mut self, items: &[(&str, Action, bool)]) {
		let mut x = self.x;
		for (label, action, gold) in items {
			let w = self.ui.text_w(label, if *gold { 15. } else { 13. }, true) + if *gold { 48. } else { 36. };
			if x + w > self.x + self.w && x > self.x {
				x = self.x;
				self.y += 54.;
			}
			self.ui.key_button(area(x, self.y, w, 44.), label, *action, *gold);
			x += w + 10.;
		}
		self.y += 56.;
	}

	/// 選ぶ部品。選択は印と太字で示し、金は使わない。
	fn choices(&mut self, items: &[(&str, Action, bool)]) {
		let p = self.ui.p;
		let mut x = self.x;
		for (label, action, on) in items {
			let w = (self.ui.text_w(label, 13., *on) + 48.).min(self.w);
			if x + w > self.x + self.w && x > self.x {
				x = self.x;
				self.y += 46.;
			}
			let b = area(x, self.y, w, 38.);
			let hot = self.ui.is_hot(*action);
			self.ui.rect(
				b,
				11.,
				if *on {
					mix_rgb(p.card_selected, p.key_bright, 0.22)
				} else {
					p.card_elevated
				},
				if *on {
					1.
				} else if hot {
					0.8
				} else {
					0.35
				},
				0.,
			);
			self.ui
				.rect(b, 11., if *on { p.key_primary } else { p.border }, 0.9, if *on { 1.4 } else { 1. });
			let (cx, cy) = (b.x + 17., b.y + 19.);
			if *on {
				self.ui.line(cx - 4., cy, cx - 1., cy + 3.5, 1.7, p.text, 1.);
				self.ui.line(cx - 1., cy + 3.5, cx + 5., cy - 4., 1.7, p.text, 1.);
			} else {
				self.ui.circle(cx, cy, 4.2, p.text_muted, 0.8, 1.2);
			}
			self.ui.text(
				b.x + 31.,
				b.y,
				b.w - 34.,
				38.,
				13.,
				*on,
				if *on { p.text } else { p.text_secondary },
				label,
			);
			self.ui.hit(*action, b);
			x += w + 8.;
		}
		self.y += 50.;
	}

	/// 横に並ぶ入力欄。
	fn fields(&mut self, items: &[(&str, FieldId)]) {
		let gap = 16.;
		let w = ((self.column() - gap * (items.len() - 1) as f32) / items.len() as f32).min(TEXT);
		for (i, (label, id)) in items.iter().enumerate() {
			let x = self.x + i as f32 * (w + gap);
			self.ui.text(x, self.y, w, 20., 12.5, true, self.ui.p.text_secondary, label);
			self.ui.field(area(x, self.y + 23., w, 40.), *id);
		}
		self.y += 78.;
	}

	fn switch(&mut self, label: &str, note: &str, on: bool, action: Action) {
		let p = self.ui.p;
		let tall = if note.is_empty() { 42. } else { 52. };
		let b = area(self.x, self.y, self.column(), tall);
		if self.ui.is_hot(action) {
			self.ui.rect(b, 12., p.card_hover, 0.4, 0.);
		}
		let track = area(b.x + 4., b.y + (tall - 24.) * 0.5, 42., 24.);
		self.ui.rect(track, 12., if on { p.live } else { p.input_bg }, 1., 0.);
		self.ui.rect(track, 12., if on { p.live } else { p.text_muted }, 1., 1.2);
		self.ui.circle(
			if on { track.right() - 12. } else { track.x + 12. },
			track.y + 12.,
			8.,
			if on { p.bg } else { p.text_muted },
			1.,
			0.,
		);
		if note.is_empty() {
			self.ui.text(b.x + 60., b.y, b.w - 66., tall, 14., true, p.text, label);
		} else {
			self.ui.text(b.x + 60., b.y + 4., b.w - 66., 22., 14., true, p.text, label);
			self.ui.text(b.x + 60., b.y + 26., b.w - 66., 20., 12.5, false, p.text_muted, note);
		}
		self.ui.hit(action, b);
		self.y += tall + 6.;
	}

	fn fact(&mut self, label: &str, value: &str) {
		self.ui.text(self.x, self.y, 150., 32., 13., false, self.ui.p.text_muted, label);
		self.ui
			.text(self.x + 150., self.y, self.column() - 150., 32., 13.5, false, self.ui.p.text, value);
		self.y += 32.;
	}

	/// 表にある項目を1つ置く。
	fn knob(&mut self, index: usize) {
		let s = self.ui.state;
		let Some(p) = s.current_profile() else { return };
		let knob = &KNOBS[index];
		let label = s.tr(knob.label);
		let note = knob.note.map(|n| s.tr(n)).unwrap_or_default();
		match knob.kind {
			Kind::Switch { .. } => self.switch(label, note, knob.on(p), Action::Knob(index)),
			Kind::Choice(list) => {
				self.head(label);
				if !note.is_empty() {
					self.hint(note);
				}
				let now = knob.chosen(p);
				let items: Vec<_> = list
					.iter()
					.enumerate()
					.map(|(i, (_, name))| (s.tr(*name), Action::KnobChoice(index, i), i == now))
					.collect();
				self.choices(&items);
			}
			Kind::Number(list) => {
				self.head(label);
				let now = knob.chosen(p);
				let items: Vec<_> = list
					.iter()
					.enumerate()
					.map(|(i, (_, name))| (s.tr(*name), Action::KnobChoice(index, i), i == now))
					.collect();
				self.choices(&items);
			}
			Kind::Slider { min, max, step, unit, .. } => {
				let c = self.ui.p;
				let w = self.column();
				let value = knob.number(p);
				self.ui.text(self.x, self.y, 150., 40., 13.5, false, c.text, label);
				let track = area(self.x + 156., self.y + 4., (w - 156. - 150.).max(80.), 32.);
				let at = ((value - min) / (max - min)) as f32;
				let (cy, knob_x) = (track.center().1, track.x + track.w * at);
				let action = Action::Slide(index);
				self.ui.rect(area(track.x, cy - 2.5, track.w, 5.), 2.5, c.input_bg, 1., 0.);
				self.ui.rect(area(track.x, cy - 2.5, track.w, 5.), 2.5, c.border, 0.9, 1.);
				self.ui
					.rect(area(track.x, cy - 2.5, (track.w * at).max(5.), 5.), 2.5, c.key_primary, 0.95, 0.);
				let hot = self.ui.is_hot(action) || self.ui.is_down(action);
				self.ui.circle(knob_x, cy, if hot { 9.5 } else { 8.5 }, c.text, 1., 0.);
				self.ui.circle(knob_x, cy, if hot { 9.5 } else { 8.5 }, c.key_primary, 1., 2.);
				self.ui.hit(action, track);
				let shown = s.i18n.format(
					unit,
					&[(
						"value",
						&format!(
							"{value:.*}",
							if step >= 1. {
								0
							} else if step >= 0.1 {
								1
							} else {
								2
							}
						),
					)],
				);
				self.ui.text(track.right() + 18., self.y, 56., 40., 13.5, true, c.text, &shown);
				if !knob.is_default(p) {
					let reset = s.tr(Msg::KnobReset);
					let b = area(track.right() + 76., self.y + 4., self.ui.text_w(reset, 12.5, false) + 18., 32.);
					let color = if self.ui.is_hot(Action::KnobReset(index)) {
						c.text
					} else {
						c.text_muted
					};
					self.ui.text_center(b, 12.5, false, color, reset);
					self.ui.hit(Action::KnobReset(index), b);
				}
				self.y += 42.;
				if !note.is_empty() {
					self.hint(note);
				}
			}
		}
	}

	fn knobs(&mut self, section: Section, wanted: impl Fn(&[&str]) -> bool) {
		let Some(p) = self.ui.state.current_profile() else { return };
		for (i, knob) in KNOBS.iter().enumerate() {
			if knob.section == section && knob.shown(p) && wanted(knob.path) {
				self.knob(i);
			}
		}
	}
}

/// 右側を描き、余った長さ（送れる量）を返す。
fn detail(ui: &mut Painter<'_>, b: Bounds, draw: impl FnOnce(&mut Pen<'_, '_>)) -> f32 {
	ui.region = Some(Region { bounds: b });
	let scroll = ui.state.current_scroll();
	// 輪郭の枠が切れないよう、少し内側から描く。
	ui.with_clip(area(b.x - 8., b.y - 4., b.w + 14., b.h + 4.), |ui| {
		let mut pen = Pen {
			ui,
			x: b.x,
			y: b.y + 2. - scroll,
			w: b.w,
		};
		draw(&mut pen);
		(pen.y + scroll - b.bottom()).max(0.)
	})
}

/// 保存の帯。右側の下端に固定し、中身と重ならないよう残りの領域を返す。
fn save_bar(ui: &mut Painter<'_>, b: Bounds, note: &str, main: (&str, Action), other: Option<(&str, Action)>) -> Bounds {
	let bar = area(b.x, b.bottom() - 60., b.w, 60.);
	ui.rect(bar, 14., ui.p.card_elevated, 0.96, 0.);
	ui.rect(bar, 14., ui.p.border, 0.9, 1.);
	let mut x = bar.right() - 8.;
	for (i, (label, action)) in std::iter::once(main).chain(other).enumerate() {
		let w = ui.text_w(label, 15., true) + 44.;
		x -= w;
		ui.key_button(area(x, bar.y + 8., w, 44.), label, action, i == 0);
		x -= 10.;
	}
	ui.text(bar.x + 18., bar.y, x - bar.x - 24., 60., 13.5, false, ui.p.text, note);
	area(b.x, b.y, b.w, b.h - 72.)
}

// ───────── 動きの元 ─────────

pub(super) fn sources(ui: &mut Painter<'_>, fw: f32, fh: f32) -> f32 {
	let s = ui.state;
	let (title, sub) = s.sources_heading();
	let page = open(ui, fw, fh, &title, &sub);
	let mut rows: Vec<Item<'_>> = s
		.profiles
		.iter()
		.enumerate()
		.map(|(i, p)| {
			let (dot, note) = s.source_state(i);
			Item::Row {
				action: Action::SelectProfile(i),
				on: i == s.selected_profile,
				dot: Some(dot),
				title: p.name(),
				note,
			}
		})
		.collect();
	rows.push(Item::Button(s.tr(Msg::SourceAdd), Action::AddSource));
	let away = s.can_put_back();
	if !away.is_empty() {
		rows.push(Item::Head(s.tr(Msg::AvatarsAway)));
		for (i, item) in away.iter().enumerate().take(12) {
			rows.push(Item::Row {
				action: Action::PutBack(i),
				on: false,
				dot: None,
				title: item.name.clone(),
				note: s.tr(Msg::AvatarPutBack).into(),
			});
		}
	}
	list(ui, page.list, &rows);
	let index = s.selected_profile;
	let Some(p) = s.current_profile() else {
		return detail(ui, page.detail, |pen| pen.para(s.tr(Msg::SkyHint)));
	};
	let mut region = page.detail;
	if p.dirty() && !s.preview_mode {
		let running = s.running(index).is_some();
		let note = if running { Msg::UnsavedLive } else { Msg::UnsavedNote };
		region = save_bar(
			ui,
			region,
			s.tr(note),
			(s.tr(Msg::ActionSave), Action::Save),
			Some((s.tr(Msg::ActionRevert), Action::Revert)),
		);
	}
	if let Some(b) = mirror_place(ui, fw, fh) {
		let c = ui.p;
		ui.rect(b, 16., mix_rgb(c.bg, c.key_primary, 0.08), 1., 0.);
		ui.rect(b, 16., c.border, 0.9, 1.);
		ui.text_center(
			area(b.x, b.bottom() - 28., b.w, 22.),
			12.5,
			false,
			c.text_secondary,
			s.tr(Msg::MirrorLabel),
		);
		region = area(region.x, region.y, region.w - 280., region.h);
	}
	detail(ui, region, |pen| {
		pen.title(&p.name());
		let tabs: Vec<_> = SECTIONS
			.iter()
			.map(|(section, msg)| (s.tr(*msg), Action::SelectSection(*section), *section == s.section))
			.collect();
		pen.choices(&tabs);
		match s.section {
			Section::Input => input(pen, index),
			Section::Parts => parts(pen, index),
			Section::Moves => moves(pen),
			Section::Targets => targets(pen),
		}
	})
}

/// 「いまの姿」の場所。動いている元を選んでいて、幅に余裕がある時だけ。
pub(super) fn mirror_place(ui: &Painter<'_>, fw: f32, fh: f32) -> Option<Bounds> {
	let s = ui.state;
	s.running(s.selected_profile)?;
	let detail = columns(fw, fh).detail;
	(detail.w > 780.).then(|| area(detail.right() - 250., detail.y, 250., 330f32.min(detail.h)))
}

fn input(pen: &mut Pen<'_, '_>, index: usize) {
	let s = pen.ui.state;
	let Some(p) = s.current_profile() else { return };
	let engine = p.engine();
	let running = s.running(index);
	let (dot, note) = s.source_state(index);
	if dot == Dot::Need && !p.dirty() {
		pen.state(dot, &note);
		if running.is_some() {
			pen.buttons(&[(s.tr(Msg::HelpSeeLog), Action::SeeRecords, false)]);
		}
	}
	pen.fields(&[(s.tr(Msg::FieldName), FieldId::Name)]);
	pen.head(s.tr(Msg::EngineTitle));
	let items = [
		(Engine::Camera, Msg::EngineCamera),
		(Engine::App, Msg::EngineApp),
		(Engine::Phone, Msg::EnginePhone),
		(Engine::Mic, Msg::EngineMic),
		(Engine::File, Msg::EngineFile),
	]
	.map(|(e, name)| (s.tr(name), Action::PickEngine(e), e == engine));
	pen.choices(&items);
	match engine {
		Engine::Camera => camera(pen),
		Engine::App | Engine::Phone => {
			let (help, field) = if engine == Engine::App {
				(Msg::AppHow, FieldId::AppAddress)
			} else {
				(Msg::PhoneHow, FieldId::PhoneAddress)
			};
			match s.field_value(field).parse::<std::net::SocketAddr>() {
				Ok(addr) => pen.para(&s.i18n.format(help, &[("port", &addr.port().to_string())])),
				Err(_) => pen.para(s.tr(Msg::NoteBadAddress)),
			}
			pen.fields(&[(s.tr(Msg::FieldVmcAddress), field)]);
			if p.expression_only() {
				pen.hint(s.tr(Msg::ExpressionOnlyOn));
			} else {
				pen.buttons(&[(s.tr(Msg::ExpressionOnly), Action::ExpressionOnly, false)]);
			}
		}
		Engine::Mic => {
			pen.para(s.tr(Msg::MicHow));
			mics(pen);
		}
		Engine::File => file(pen),
	}
	if engine != Engine::Mic {
		pen.head(s.tr(Msg::VoiceTitle));
		let voice = p.flag(&[RUN, "microphoneEnabled"]).unwrap_or(false);
		pen.switch(s.tr(Msg::VoiceSwitch), s.tr(Msg::MicAlsoNote), voice, Action::ToggleMic);
		if voice {
			for (dot, text) in s.voice_state(index) {
				pen.state(dot, &text);
			}
			mics(pen);
		}
	}
	pen.gap(8.);
	pen.fields(&[(s.tr(Msg::FieldNotes), FieldId::Note)]);
	pen.gap(6.);
	let mut items = Vec::new();
	if running.is_none() {
		// 保存の帯が出ている間は、そちらが次の一手。
		items.push((s.tr(Msg::SourceStart), Action::LaunchProfile(index), !p.dirty() && dot != Dot::Need));
	}
	items.push((s.tr(Msg::ActionDuplicate), Action::Duplicate, false));
	if running.is_none() && !p.is_new() {
		items.push((s.tr(Msg::ActionPutAway), Action::AskPutAway, false));
	}
	pen.buttons(&items);
	if let Some(c) = running {
		pen.head(s.tr(Msg::NowTitle));
		let rate = |v: f32| s.i18n.format(Msg::RateValue, &[("count", &format!("{v:.0}"))]);
		if engine != Engine::Mic {
			pen.fact(s.tr(Msg::NowInput), &rate(c.capture_fps));
			pen.fact(s.tr(Msg::NowTracked), &rate(c.inference_fps));
		}
		pen.fact(s.tr(Msg::NowSent), &rate(c.sent_rate()));
		// 測れた時だけ出すと、下のボタンが上下に動いて押し損ねる。
		let share = format!("{:.0}", c.cpu.ceil());
		pen.fact(s.tr(Msg::NowCpu), &s.i18n.format(Msg::NowCpuValue, &[("share", &share)]));
		let minutes = c.age.as_secs() / 60;
		pen.fact(
			s.tr(Msg::NowTime),
			&s.i18n.format(
				Msg::NowTimeValue,
				&[("h", &(minutes / 60).to_string()), ("m", &(minutes % 60).to_string())],
			),
		);
		pen.gap(10.);
		let mut items = vec![(s.tr(Msg::SourceStop), Action::StopCapturer(c.id), false)];
		if engine != Engine::Mic && !p.recorded() {
			let recording = s.recording.as_ref().map(|r| r.capturer);
			if recording.is_none() {
				let on = s.settings.record_as_sent;
				let note = if on { Msg::RecordAsSentNote } else { Msg::RecordBeforeNote };
				pen.switch(s.tr(Msg::RecordAsSent), s.tr(note), on, Action::ToggleRecordAsSent);
			}
			match recording {
				None => items.push((s.tr(Msg::RecordStart), Action::Record(c.id), false)),
				Some(id) if id == c.id => items.push((s.tr(Msg::RecordEnd), Action::EndRecording, false)),
				Some(_) => {}
			}
		}
		items.push((s.tr(Msg::NowKeep), Action::Snapshot(c.id), false));
		pen.buttons(&items);
	}
}

fn camera(pen: &mut Pen<'_, '_>) {
	let s = pen.ui.state;
	let Some(p) = s.current_profile() else { return };
	if let Some(c) = s.running(s.selected_profile) {
		for notice in &c.notices {
			pen.para(&s.camera_advice(c, *notice));
		}
	}
	pen.head(s.tr(Msg::EngineCamera));
	let now = s.camera_id(p);
	if s.cameras.is_empty() {
		pen.state(Dot::Need, s.tr(Msg::CameraNone));
	} else {
		let items: Vec<_> = s
			.cameras
			.iter()
			.enumerate()
			.map(|(i, c)| (c.label.as_str(), Action::PickCamera(i), c.id == now))
			.collect();
		pen.choices(&items);
		if s.cameras.iter().all(|c| c.id != now) {
			pen.state(Dot::Need, s.tr(Msg::CameraMissing));
		}
	}
	pen.buttons(&[(s.tr(Msg::CameraSearch), Action::RefreshDevices, false)]);
	pen.head(s.tr(Msg::CameraSize));
	pen.hint(s.tr(Msg::CameraSizeNote));
	let size = size_of(p);
	let names: Vec<_> = s
		.sizes(p)
		.into_iter()
		.map(|v| (format!("{} × {}", v.0, v.1), Some(v) == size))
		.collect();
	let items: Vec<_> = names
		.iter()
		.enumerate()
		.map(|(i, (name, on))| (name.as_str(), Action::PickSize(i), *on))
		.collect();
	pen.choices(&items);
	pen.head(s.tr(Msg::CameraRate));
	let rate = p.number(&[PIPE, "inputFps"]).map(|n| n as u32);
	let names: Vec<_> = s
		.rates(p)
		.into_iter()
		.map(|r| (s.i18n.format(Msg::RateValue, &[("count", &r.to_string())]), Some(r) == rate))
		.collect();
	let mut items = vec![(s.tr(Msg::ChoiceAuto), Action::PickRate(0), rate.is_none())];
	items.extend(
		names
			.iter()
			.enumerate()
			.map(|(i, (name, on))| (name.as_str(), Action::PickRate(i + 1), *on)),
	);
	pen.choices(&items);
	let now = p.number(&[RUN, "cameraExposure"]).map(|n| n as i32);
	let names: Vec<_> = s
		.shutter_choices(p)
		.into_iter()
		.map(|v| (s.i18n.format(Msg::ShutterValue, &[("part", shutter_name(v))]), Some(v) == now))
		.collect();
	if !names.is_empty() {
		pen.head(s.tr(Msg::CameraShutter));
		pen.hint(s.tr(Msg::CameraShutterNote));
		let mut items = vec![(s.tr(Msg::ChoiceAuto), Action::PickShutter(0), now.is_none())];
		items.extend(
			names
				.iter()
				.enumerate()
				.map(|(i, (name, on))| (name.as_str(), Action::PickShutter(i + 1), *on)),
		);
		pen.choices(&items);
	}
}

/// カメラでなじみのある数で呼ぶ。
fn shutter_name(value: i32) -> &'static str {
	match value {
		-6 => "60",
		-7 => "125",
		-8 => "250",
		_ => "500",
	}
}

fn file(pen: &mut Pen<'_, '_>) {
	let s = pen.ui.state;
	let Some(p) = s.current_profile() else { return };
	pen.head(s.tr(Msg::EngineFile));
	let path = std::path::Path::new(p.text(&[PIPE, "inputPath"]));
	pen.lines(
		path.file_name().and_then(|f| f.to_str()).unwrap_or(s.tr(Msg::FileNone)),
		14.,
		pen.ui.p.text,
		1,
	);
	if let Some(dir) = path.parent().and_then(|d| d.to_str()).filter(|d| !d.is_empty()) {
		pen.hint(dir);
	}
	let mut items = vec![(s.tr(Msg::ActionPickFile), Action::PickFile, false)];
	if p.recorded() {
		items.push((s.tr(Msg::ClipFolder), Action::OpenRecordings, false));
	}
	pen.buttons(&items);
	if p.recorded() {
		return clip(pen);
	}
	if p.text(&[PIPE, "input"]) == "file-video" && s.settings.ffmpeg.is_empty() && p.text(&[PIPE, "inputFfmpegPath"]).is_empty() {
		pen.state(Dot::Need, s.tr(Msg::FileNeedsFfmpeg));
	}
}

/// 録った動きの、使う所と繰り返し。
fn clip(pen: &mut Pen<'_, '_>) {
	let s = pen.ui.state;
	let Some(p) = s.current_profile() else { return };
	let info = s.clips.get(p.text(&[PIPE, "inputPath"]));
	match info {
		Some(Some(clip)) => {
			pen.fact(s.tr(Msg::ClipLength), &crate::sky::clock(clip.seconds.round() as u64));
			// ほかのアプリの動きには、この区別が無い。
			if exchange::Kind::of(std::path::Path::new(p.text(&[PIPE, "inputPath"]))).is_none() {
				let kind = if clip.as_sent { Msg::ClipAsSent } else { Msg::ClipBefore };
				pen.fact(s.tr(Msg::ClipKind), s.tr(kind));
			}
		}
		Some(None) => return pen.state(Dot::Need, s.tr(Msg::ClipBroken)),
		None => {}
	}
	pen.head(s.tr(Msg::ClipRepeat));
	let on = p.flag(&CLIP_REPEAT).unwrap_or(true);
	pen.choices(&[
		(s.tr(Msg::ClipLoop), Action::PickRepeat(true), on),
		(s.tr(Msg::ClipOnce), Action::PickRepeat(false), !on),
	]);
	pen.hint(s.tr(if on { Msg::ClipLoopNote } else { Msg::ClipOnceNote }));
	pen.head(s.tr(Msg::ClipPart));
	pen.fields(&[(s.tr(Msg::ClipStart), FieldId::ClipStart), (s.tr(Msg::ClipEnd), FieldId::ClipEnd)]);
	pen.head(s.tr(Msg::ClipExport));
	if let Some(Some(clip)) = info
		&& !clip.as_sent
	{
		return pen.hint(s.tr(Msg::ClipExportBefore));
	}
	let names = exchange::Kind::ALL.map(|kind| (format!(".{}", kind.extension()), kind));
	let items: Vec<_> = names
		.iter()
		.map(|(name, kind)| (name.as_str(), Action::ExportClip(*kind), false))
		.collect();
	pen.buttons(&items);
	pen.hint(s.tr(Msg::ClipExportNote));
}

fn mics(pen: &mut Pen<'_, '_>) {
	let s = pen.ui.state;
	let Some(p) = s.current_profile() else { return };
	let device = p.text(&[RUN, "microphoneDevice"]);
	let mut items = vec![(s.tr(Msg::VoiceDefault), Action::PickMic(0), device.is_empty())];
	items.extend(
		s.mics
			.iter()
			.enumerate()
			.map(|(i, mic)| (mic.as_str(), Action::PickMic(i + 1), device == mic)),
	);
	pen.choices(&items);
	if !device.is_empty() && s.mics.iter().all(|mic| mic != device) {
		pen.state(Dot::Need, &s.i18n.format(Msg::VoiceMissing, &[("name", device)]));
	}
	if let Some(gain) = KNOBS.iter().position(|k| k.label == Msg::KnobGain) {
		pen.knob(gain);
	}
}

fn parts(pen: &mut Pen<'_, '_>, index: usize) {
	let s = pen.ui.state;
	let Some(p) = s.current_profile() else { return };
	if p.engine() == Engine::Mic {
		return pen.para(s.tr(Msg::MicOnlyMouth));
	}
	pen.para(s.tr(Msg::PartsNote));
	pen.knobs(Section::Parts, |_| true);
	pen.head(s.tr(Msg::PoseTitle));
	let running = s.running(index);
	if p.get(&[RUN, MOD, "neutralCalibrationRotations"]).is_some() {
		pen.switch(
			s.tr(Msg::PoseUse),
			s.tr(Msg::PoseUseNote),
			p.flag(&[RUN, MOD, "neutralCalibrationEnabled"]).unwrap_or(false),
			Action::TogglePosture,
		);
	} else {
		pen.hint(s.tr(Msg::PoseNever));
	}
	if p.get(&[RUN, MOD, "facePoseModel"]).is_some() {
		pen.switch(
			s.tr(Msg::FaceUse),
			s.tr(Msg::FaceUseNote),
			p.flag(&[RUN, MOD, "facePoseModel", "enabled"]).unwrap_or(false),
			Action::ToggleFaceModel,
		);
	}
	if p.get(&[RUN, MOD, "faceRange"]).is_some() {
		pen.switch(
			s.tr(Msg::RangeUse),
			s.tr(Msg::RangeUseNote),
			p.flag(&[RUN, MOD, "faceRange", "enabled"]).unwrap_or(false),
			Action::ToggleFaceRange,
		);
	}
	match running {
		Some(c) => {
			let mut items = vec![(s.tr(Msg::PoseStart), Action::Calibrate(c.id), false)];
			if p.sees() {
				items.push((s.tr(Msg::FaceStart), Action::BuildFaceModel(c.id), false));
				items.push((s.tr(Msg::RangeStart), Action::MatchFace(c.id), false));
			}
			pen.gap(6.);
			pen.buttons(&items);
		}
		None => pen.hint(s.tr(Msg::PoseWhenLive)),
	}
}

fn moves(pen: &mut Pen<'_, '_>) {
	let s = pen.ui.state;
	let Some(p) = s.current_profile() else { return };
	if p.engine() == Engine::Mic {
		return pen.para(s.tr(Msg::MicNoMoves));
	}
	pen.head(s.tr(Msg::SmoothTitle));
	let now = knobs::smoothing(p);
	let mut items: Vec<_> = SMOOTH
		.iter()
		.enumerate()
		.map(|(i, msg)| (s.tr(*msg), Action::PickSmooth(i), now == Some(i)))
		.collect();
	if now.is_none() {
		items.push((s.tr(Msg::SmoothOwn), Action::SelectSection(Section::Moves), true));
	}
	pen.choices(&items);
	if p.engine() == Engine::Camera {
		pen.head(s.tr(Msg::EffortTitle));
		pen.hint(s.tr(Msg::EffortNote));
		let now = knobs::effort(p);
		let mut items: Vec<_> = EFFORT
			.iter()
			.enumerate()
			.map(|(i, msg)| (s.tr(*msg), Action::PickEffort(i), now == Some(i)))
			.collect();
		if now.is_none() {
			items.push((s.tr(Msg::SmoothOwn), Action::SelectSection(Section::Moves), true));
		}
		pen.choices(&items);
	}
	pen.knobs(Section::Moves, |_| true);
}

fn targets(pen: &mut Pen<'_, '_>) {
	let s = pen.ui.state;
	let Some(p) = s.current_profile() else { return };
	let on = p.targets();
	pen.gap(10.);
	if !on.contains(&true) {
		pen.state(Dot::Need, s.tr(Msg::SkyNoTargetSub));
	}
	pen.switch("U.N. Avatar", s.tr(Msg::TargetAvatarNote), on[0], Action::ToggleTarget(0));
	if on[0] {
		pen.fields(&[(s.tr(Msg::FieldKey), FieldId::AvatarKey)]);
		pen.hint(s.tr(Msg::FieldKeyNote));
		match s.running(s.selected_profile) {
			Some(c) if c.zenoh_fps > 0. => pen.state(Dot::Good, &s.i18n.format(Msg::SendRate, &[("fps", &format!("{:.1}", c.zenoh_fps))])),
			Some(_) => pen.state(Dot::Need, s.tr(Msg::SendIdle)),
			None => pen.state(Dot::Off, s.tr(Msg::SendStart)),
		}
		if p.number(&[RUN, "zenohPlainTcpPort"]).is_some_and(|port| port > 0.) {
			pen.hint(s.tr(Msg::OldPort));
		}
		let far = p.sends_far();
		pen.switch(s.tr(Msg::TargetLan), s.tr(Msg::TargetLanNote), far, Action::ToggleLan);
		if far {
			other_pcs(pen);
		}
	}
	if p.engine() == Engine::Mic {
		return pen.para(s.tr(Msg::MicTargets));
	}
	pen.gap(8.);
	pen.switch(s.tr(Msg::TargetVmc), s.tr(Msg::TargetVmcNote), on[1], Action::ToggleTarget(1));
	if on[1] {
		pen.fields(&[(s.tr(Msg::FieldTarget), FieldId::VmcTarget)]);
	}
	pen.gap(8.);
	pen.switch("VRChat", s.tr(Msg::TargetVrcNote), on[2], Action::ToggleTarget(2));
	if on[2] {
		pen.fields(&[(s.tr(Msg::FieldTarget), FieldId::VrcTarget)]);
		pen.knobs(Section::Targets, |_| true);
	}
}

/// 別の PC とつなぐのに要る物。
fn other_pcs(pen: &mut Pen<'_, '_>) {
	let s = pen.ui.state;
	pen.hint(s.tr(Msg::LanNote));
	pen.head(s.tr(Msg::LanCode));
	pen.hint(s.tr(Msg::LanCodeNote));
	// 配信に映っても読めないように、頼まれるまで伏せる。
	let code = if s.code_shown {
		&s.settings.lan_code
	} else {
		"••••-••••-••••"
	};
	pen.lines(code, 18., pen.ui.p.text, 1);
	let show = if s.code_shown { Msg::LanHide } else { Msg::LanShow };
	pen.buttons(&[
		(s.tr(show), Action::ShowCode, false),
		(s.tr(Msg::LanCopy), Action::CopyCode, false),
		(s.tr(Msg::LanNew), Action::AskNewCode, false),
	]);
	pen.fields(&[(s.tr(Msg::LanEnter), FieldId::LanCode)]);
	match s.running(s.selected_profile).map(|c| &c.lan) {
		Some(Some(LanView::Open(address))) => pen.fact(s.tr(Msg::LanAddress), address),
		Some(Some(LanView::Failed)) => pen.state(Dot::Need, s.tr(Msg::LanFailed)),
		Some(Some(LanView::Alone)) => pen.fact(s.tr(Msg::LanAddress), s.tr(Msg::LanAlone)),
		_ => pen.fact(s.tr(Msg::LanAddress), s.tr(Msg::LanLater)),
	}
	pen.gap(8.);
}

// ───────── 設定 ─────────

pub(super) fn preferences(ui: &mut Painter<'_>, fw: f32, fh: f32) -> f32 {
	let s = ui.state;
	let errors = s.logs.iter().filter(|l| l.level == LogLevel::Error).count();
	let page = open(ui, fw, fh, s.tr(Msg::NavSettings), s.tr(Msg::PrefSub));
	let theme = match s.settings.theme_mode {
		ThemePreference::AnnularEclipse => Msg::ThemeAnnular,
		ThemePreference::MidnightSun => Msg::ThemeMidnight,
		ThemePreference::LunarEclipse => Msg::ThemeLunar,
		_ => Msg::ThemeSystem,
	};
	let error_note = if errors > 0 {
		s.i18n.format(Msg::PrefErrors, &[("count", &errors.to_string())])
	} else {
		String::new()
	};
	let rows: Vec<Item<'_>> = [
		(Pref::Look, Msg::PrefLook, s.tr(theme).to_string()),
		(Pref::Start, Msg::PrefStart, String::new()),
		(Pref::Tools, Msg::PrefTools, String::new()),
		(Pref::Records, Msg::PrefRecords, error_note),
		(Pref::About, Msg::PrefAbout, format!("U.N. Motion {}", s.version)),
	]
	.into_iter()
	.map(|(pref, title, note)| Item::Row {
		action: Action::SelectPref(pref),
		on: s.pref == pref,
		dot: None,
		title: s.tr(title).to_string(),
		note,
	})
	.collect();
	list(ui, page.list, &rows);
	match s.pref {
		Pref::Look => detail(ui, page.detail, themes),
		Pref::Start => detail(ui, page.detail, start),
		Pref::Tools => detail(ui, page.detail, tools),
		Pref::Records => records(ui, page.detail),
		Pref::About => detail(ui, page.detail, about),
	}
}

fn themes(pen: &mut Pen<'_, '_>) {
	let s = pen.ui.state;
	pen.title(s.tr(Msg::PrefLook));
	pen.head(s.tr(Msg::SettingsThemeLabel));
	let options = [
		(ThemeOption::System, Msg::ThemeSystem, Msg::ThemeSystemSub, None),
		(
			ThemeOption::Annular,
			Msg::ThemeAnnular,
			Msg::ThemeAnnularSub,
			Some(ThemeId::AnnularEclipse),
		),
		(
			ThemeOption::Midnight,
			Msg::ThemeMidnight,
			Msg::ThemeMidnightSub,
			Some(ThemeId::MidnightSun),
		),
		(ThemeOption::Lunar, Msg::ThemeLunar, Msg::ThemeLunarSub, Some(ThemeId::LunarEclipse)),
	];
	let gap = 12.;
	let columns = if pen.w >= 860. { 4 } else { 2 };
	let w = ((pen.w - gap * (columns - 1) as f32) / columns as f32).min(230.);
	for (i, (option, title, sub, id)) in options.into_iter().enumerate() {
		let b = area(
			pen.x + (i % columns) as f32 * (w + gap),
			pen.y + (i / columns) as f32 * 132.,
			w,
			120.,
		);
		let on = s.settings.theme_mode == option.to_pref();
		let p = pen.ui.p;
		pen.ui.rect(b, 14., if on { p.card_selected } else { p.card }, 0.95, 0.);
		// 見本は、そのテーマの本物の色で描く。
		let ids: &[ThemeId] = match &id {
			Some(id) => std::slice::from_ref(id),
			None => &[ThemeId::MidnightSun, ThemeId::AnnularEclipse],
		};
		let part = (b.w - 20.) / ids.len() as f32;
		for (k, id) in ids.iter().enumerate() {
			let q = ResolvedPalette::build(*id, AppKeyColor::UN_MOTION, p.richness);
			let r = area(b.x + 10. + part * k as f32, b.y + 10., part, 44.);
			pen.ui.rect(r, 8., q.bg, 1., 0.);
			pen.ui.rect(area(r.x + 12., r.y + 13., part * 0.42, 4.), 2., q.text, 0.95, 0.);
			pen.ui.rect(area(r.x + 12., r.y + 25., part * 0.30, 4.), 2., q.text_muted, 0.95, 0.);
			pen.ui
				.rect(area(r.right() - 42., r.y + 15., 30., 14.), 7., q.gold_key.face_bottom, 1., 0.);
		}
		pen.ui
			.rect(b, 14., if on { p.text } else { p.border }, 0.95, if on { 2. } else { 1. });
		pen.ui.text(b.x + 14., b.y + 62., b.w - 28., 24., 14., true, p.text, s.tr(title));
		pen.ui
			.text(b.x + 14., b.y + 86., b.w - 28., 22., 12., false, p.text_secondary, s.tr(sub));
		pen.ui.hit(Action::PickTheme(option), b);
	}
	pen.gap((4 / columns) as f32 * 132.);
	pen.head(s.tr(Msg::LangTitle));
	let now = &s.settings.locale;
	let mut items = vec![(s.tr(Msg::ThemeSystem), Action::SetLocale(0), now == "system" || now.is_empty())];
	for (i, locale) in s.i18n.available().iter().enumerate() {
		let label = match locale.as_str() {
			"ja-JP" => "日本語",
			"en-US" => "English",
			other => other,
		};
		items.push((label, Action::SetLocale(i + 1), now.eq_ignore_ascii_case(locale)));
	}
	pen.choices(&items);
}

fn start(pen: &mut Pen<'_, '_>) {
	let s = pen.ui.state;
	let v = &s.settings;
	pen.title(s.tr(Msg::PrefStart));
	pen.gap(6.);
	let who: Vec<_> = s.starters().into_iter().map(|i| s.profiles[i].name()).collect();
	let who = who.join(s.tr(Msg::NameJoin));
	let auto = s.i18n.format(Msg::StartAutoNote, &[("name", &who)]);
	pen.switch(
		s.tr(Msg::StartAuto),
		&auto,
		v.auto_launch,
		Action::ToggleSetting(SettingToggle::AutoLaunch),
	);
	pen.head(s.tr(Msg::TrayTitle));
	pen.switch(
		s.tr(Msg::TrayUse),
		s.tr(Msg::TrayUseNote),
		v.system_tray_enabled,
		Action::ToggleSetting(SettingToggle::SystemTray),
	);
	if v.system_tray_enabled {
		pen.switch(
			s.tr(Msg::TrayClose),
			"",
			v.close_to_tray_while_running,
			Action::ToggleSetting(SettingToggle::CloseToTray),
		);
		pen.switch(
			s.tr(Msg::TrayMinimize),
			"",
			v.minimize_to_tray,
			Action::ToggleSetting(SettingToggle::MinimizeToTray),
		);
		pen.switch(
			s.tr(Msg::TrayStart),
			"",
			v.start_minimized_to_tray,
			Action::ToggleSetting(SettingToggle::StartMinimized),
		);
	}
}

fn tools(pen: &mut Pen<'_, '_>) {
	let s = pen.ui.state;
	pen.title(s.tr(Msg::PrefTools));
	pen.para(s.tr(Msg::ToolsNote));
	pen.fields(&[("FFmpeg", FieldId::Ffmpeg)]);
	pen.buttons(&[(s.tr(Msg::ActionPickFile), Action::PickFfmpeg, false)]);
}

fn records(ui: &mut Painter<'_>, b: Bounds) -> f32 {
	let s = ui.state;
	let mut pen = Pen {
		ui,
		x: b.x,
		y: b.y + 2.,
		w: b.w,
	};
	pen.title(s.tr(Msg::PrefRecords));
	let on = |f| s.log_filter == f;
	pen.choices(&[
		(s.tr(Msg::LogsFilterAll), Action::SetLogFilter(LogFilter::All), on(LogFilter::All)),
		(
			s.tr(Msg::LogsFilterWarn),
			Action::SetLogFilter(LogFilter::Warn),
			on(LogFilter::Warn),
		),
		(
			s.tr(Msg::LogsFilterError),
			Action::SetLogFilter(LogFilter::Error),
			on(LogFilter::Error),
		),
	]);
	let mut x = b.right();
	for (label, action) in [(Msg::ActionExportLogs, Action::ExportLogs), (Msg::ActionClear, Action::ClearLogs)] {
		let w = pen.ui.text_w(s.tr(label), 13., true) + 34.;
		x -= w;
		pen.ui.key_button(area(x, b.y + 42., w, 38.), s.tr(label), action, false);
		x -= 10.;
	}
	let room = area(b.x, pen.y + 4., b.w, b.bottom() - pen.y - 4.);
	ui.region = Some(Region { bounds: room });
	let p = ui.p;
	let shown: Vec<_> = s
		.logs
		.iter()
		.rev()
		.filter(|l| match s.log_filter {
			LogFilter::All => true,
			LogFilter::Warn => l.level != LogLevel::Info,
			LogFilter::Error => l.level == LogLevel::Error,
		})
		.collect();
	if shown.is_empty() {
		ui.text(room.x, room.y + 8., room.w, 24., 13.5, false, p.text_muted, s.tr(Msg::LogsEmpty));
		return 0.;
	}
	let row = 26.;
	let scroll = s.current_scroll();
	ui.with_clip(room, |ui| {
		for (i, entry) in shown.iter().enumerate() {
			let y = room.y + i as f32 * row - scroll;
			if y + row < room.y || y > room.bottom() {
				continue;
			}
			ui.text(room.x, y, 70., row, 12.5, false, p.text_muted, &entry.time);
			let color = match entry.level {
				LogLevel::Info => p.text_secondary,
				LogLevel::Warn => p.warning,
				LogLevel::Error => p.danger,
			};
			if entry.level != LogLevel::Info {
				draw_dot(ui, room.x + 80., y + 13., Dot::Need);
			}
			ui.text(room.x + 94., y, room.w - 100., row, 12.5, false, color, &entry.text);
		}
	});
	(shown.len() as f32 * row - room.h).max(0.)
}

fn about(pen: &mut Pen<'_, '_>) {
	let s = pen.ui.state;
	pen.title("U.N. Motion");
	pen.fact(s.tr(Msg::AboutVersion), s.version);
	pen.fact(s.tr(Msg::AboutFolder), &s.dir.display().to_string());
	pen.gap(8.);
	pen.buttons(&[(s.tr(Msg::ActionOpenFolder), Action::OpenFolder, false)]);
	pen.head(s.tr(Msg::AboutUpdate));
	pen.hint(s.tr(Msg::AboutUpdateNote));
	pen.buttons(&[(s.tr(Msg::SettingsUnpmCheck), Action::CheckUpdates, false)]);
}

// ───────── たずねる ─────────

/// 進む前に、一つだけたずねる。
pub(super) fn ask(ui: &mut Painter<'_>, fw: f32, fh: f32) {
	let s = ui.state;
	let Some(ask) = s.ask else { return };
	let name = |i: usize| s.profiles.get(i).map(|p| p.name()).unwrap_or_default();
	let (title, body, who, choices): (_, _, _, &[Msg]) = match ask {
		Ask::Exit => {
			let names: Vec<_> = s.profiles.iter().filter(|p| p.dirty()).map(|p| p.name()).collect();
			(
				Msg::AskExitTitle,
				Msg::AskExitBody,
				names.join(s.tr(Msg::ListAnd)),
				&[Msg::ActionSave, Msg::AskDrop, Msg::AskCancel],
			)
		}
		Ask::PutAway(i) => (Msg::AskAwayTitle, Msg::AskAwayBody, name(i), &[Msg::ActionPutAway, Msg::AskCancel]),
		Ask::NewCode => (Msg::AskCodeTitle, Msg::AskCodeBody, String::new(), &[Msg::LanNew, Msg::AskCancel]),
		Ask::Changed(i) => (
			Msg::AskChangedTitle,
			Msg::AskChangedBody,
			name(i),
			&[Msg::AskChangedOpen, Msg::AskChangedOver, Msg::AskCancel],
		),
	};
	let p = ui.p;
	ui.rect(
		area(0., 0., fw, fh),
		0.,
		p.dialog.backdrop,
		f32::from(p.dialog.backdrop_alpha) / 255.,
		0.,
	);
	// 外側を押しても、答えたことにはしない。後ろの画面にも届かせない。
	ui.hits.clear();
	let w = 520f32.min(fw - 48.);
	let text = s.i18n.format(body, &[("name", &who)]);
	let style = TextStyle::new(14.).line_height(24.).lines(4);
	let h = 142. + ui.block_h(w - 56., &text, &style);
	let b = area((fw - w) * 0.5, (fh - h) * 0.42, w, h);
	ui.glow(b, 18., 24., 0x000000, 0.4);
	ui.rect(b, 18., p.dialog.panel, 1., 0.);
	ui.rect(b, 18., p.dialog.border, 0.9, 1.);
	ui.heading(area(b.x + 28., b.y + 20., w - 56., 32.), 22., p.text, s.tr(title));
	ui.block(b.x + 28., b.y + 62., w - 56., &text, &style, p.text_secondary);
	let mut right = b.right() - 28.;
	for (i, msg) in choices.iter().enumerate() {
		let label = s.tr(*msg);
		// 「戻る」はいつも 2 番。
		let answer = if *msg == Msg::AskCancel { 2 } else { i };
		let bw = ui.text_w(label, 15., true) + 40.;
		right -= bw;
		ui.key_button(
			area(right, b.bottom() - 60., bw, 40.),
			label,
			Action::Answer(answer),
			i == 0 && ask == Ask::Exit,
		);
		right -= 10.;
	}
}

impl Painter<'_> {
	fn field(&mut self, b: Bounds, id: FieldId) {
		let s = self.state;
		let p = self.p;
		let editing = s.active_field.as_ref().filter(|(active, _)| *active == id).map(|(_, field)| field);
		self.rect(b, 10., p.input_bg, 1., 0.);
		self.rect(
			b,
			10.,
			if self.is_hot(Action::FocusField(id)) {
				p.text_secondary
			} else {
				p.border
			},
			1.,
			1.,
		);
		if editing.is_some() {
			self.rect(area(b.x - 3., b.y - 3., b.w + 6., b.h + 6.), 13., p.border_focus, 0.96, 2.);
		}
		let value = s.field_value(id);
		let inner = area(b.x + 12., b.y, b.w - 24., b.h);
		let clip = self.clip.map_or(inner, |c| {
			let (x, y) = (c.x.max(inner.x), c.y.max(inner.y));
			area(
				x,
				y,
				(c.right().min(inner.right()) - x).max(0.),
				(c.bottom().min(inner.bottom()) - y).max(0.),
			)
		});
		let Some(field) = editing else {
			self.with_clip(clip, |ui| ui.text(inner.x, inner.y, inner.w, inner.h, 14., false, p.text, &value));
			self.hit(Action::FocusField(id), b);
			return;
		};
		let shown = field.display();
		let caret = shown
			.selection
			.map(|s| s.caret)
			.or_else(|| shown.composing.as_ref().map(|r| r.end))
			.unwrap_or(shown.text.len());
		let width = |ui: &mut Self, end: usize| ui.text_w(shown.text.get(..end).unwrap_or(&shown.text), 14., false);
		let at = width(self, caret);
		// 入力位置が欄の外へ出る長さなら、見えるところまで送る。
		let shift = (at - inner.w + 4.).max(0.);
		let x = inner.x - shift;
		let marked = shown.selection.filter(|s| s.anchor != s.caret).map(|s| s.range());
		let marked = marked.map(|r| (width(self, r.start), width(self, r.end)));
		let composing = shown.composing.as_ref().map(|r| (width(self, r.start), width(self, r.end)));
		// 変換中は、読みの先頭に候補を合わせる。
		self.caret = Some(area(x + composing.map_or(at, |(from, _)| from), b.y + 10., 1.5, 20.));
		self.with_clip(clip, |ui| {
			if let Some((from, to)) = marked {
				ui.rect(area(x + from, b.y + 9., to - from, 22.), 3., p.key_primary, 0.35, 0.);
			}
			ui.text(x, inner.y, inner.w + shift + 8., inner.h, 14., false, p.text, &shown.text);
			if let Some((from, to)) = composing {
				ui.line(x + from, b.bottom() - 9., x + to, b.bottom() - 9., 1.4, p.key_primary, 0.9);
			}
			ui.rect(area(x + at, b.y + 10., 1.5, 20.), 0., p.text, 1., 0.);
		});
		self.hit(Action::FocusField(id), b);
	}
}
