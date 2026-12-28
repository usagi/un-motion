//! 窓の描画。共通の部品と上部をここに置き、画面ごとの中身は `ui/` に分ける。

use crate::i18n::Msg;
use crate::state::{Action, AppState, Tab};
use crate::theme::{ResolvedPalette, Richness};
use unuit::{Bounds, area};
use unuit_ui::software::{Align, Canvas, FontRole, Fonts, TextStyle, mix_rgb};
use unuit_ui::standard::Surface;

mod pages;
mod sky;

pub const HEADER_H: f32 = 64.;

pub struct FontSet {
	/// 本文。太字と、見出しの明朝も入っている。
	pub fonts: Fonts,
	pub backdrop: Backdrop,
	pub has_japanese: bool,
}

/// 光のにじむ背景と星空。変わった時だけ描き直し、ふだんは写すだけにする。
#[derive(Default)]
pub struct Backdrop {
	key: Option<Key>,
	pixels: Vec<u32>,
	/// うさぎ以外を描き終えた絵。姿が動いただけなら、これを写して上に描く。
	scene: Option<Scene>,
}

type Key = (usize, usize, u32, ResolvedPalette, Option<bool>, bool);

struct Scene {
	pixels: Vec<u32>,
	hits: Vec<(Action, Bounds)>,
	max_scroll: f32,
	list: Option<(Region, f32)>,
	caret: Option<Bounds>,
}

/// 中身を送れる範囲。
#[derive(Clone, Copy)]
struct Region {
	bounds: Bounds,
}

pub struct FrameOutput {
	pub hits: Vec<(Action, Bounds)>,
	pub max_scroll: f32,
	/// 左の一覧の場所と、送れる量。
	pub list_rect: Option<Bounds>,
	pub list_max: f32,
	/// 文字を入れている所。変換の候補を、この近くに出してもらう。
	pub caret: Option<Bounds>,
}

fn role(bold: bool) -> FontRole {
	if bold { FontRole::Strong } else { FontRole::Body }
}

struct Painter<'a> {
	pixels: &'a mut [u32],
	stride: usize,
	scale: f32,
	fonts: &'a mut FontSet,
	p: ResolvedPalette,
	state: &'a AppState,
	hits: Vec<(Action, Bounds)>,
	clip: Option<Bounds>,
	region: Option<Region>,
	list: Option<(Region, f32)>,
	caret: Option<Bounds>,
}

impl<'a> Painter<'a> {
	fn canvas(&mut self) -> Canvas<'_> {
		Canvas::new(self.pixels, self.stride, self.scale, &mut self.fonts.fonts).expect("valid frame buffer")
	}

	fn with_clip<R>(&mut self, b: Bounds, draw: impl FnOnce(&mut Self) -> R) -> R {
		let prev = self.clip;
		self.clip = Some(b);
		let out = draw(self);
		self.clip = prev;
		out
	}

	fn run_clipped<R>(&mut self, f: impl FnOnce(&mut Canvas<'_>) -> R) -> R {
		let clip = self.clip;
		let mut c = self.canvas();
		if let Some(cb) = clip {
			c.clipped(cb, f).expect("valid clip")
		} else {
			f(&mut c)
		}
	}

	fn fill_bg(&mut self, color: u32) {
		self.run_clipped(|c| c.fill_bg(color));
	}

	fn rect(&mut self, b: Bounds, r: f32, color: u32, alpha: f32, stroke: f32) {
		self.run_clipped(|c| c.rect_alpha(b, r, color, alpha, stroke));
	}

	fn grad(&mut self, b: Bounds, r: f32, start: u32, end: u32, angle: f32, alpha: f32) {
		self.run_clipped(|c| c.rect_gradient(b, r, start, end, angle, alpha));
	}

	fn glow(&mut self, b: Bounds, r: f32, spread: f32, color: u32, alpha: f32) {
		self.run_clipped(|c| c.glow(b, r, spread, color, alpha));
	}

	fn circle(&mut self, cx: f32, cy: f32, r: f32, color: u32, alpha: f32, stroke: f32) {
		self.run_clipped(|c| c.circle(cx, cy, r, color, alpha, stroke));
	}

	fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, t: f32, color: u32, alpha: f32) {
		self.run_clipped(|c| c.line(x0, y0, x1, y1, t, color, alpha));
	}

	fn text_w(&mut self, text: &str, size: f32, bold: bool) -> f32 {
		let style = TextStyle::new(size).role(role(bold));
		self.fonts.fonts.text_extent(text, &style, f32::INFINITY).map_or(0., |(w, _)| w)
	}

	fn styled(&mut self, b: Bounds, label: &str, style: TextStyle, color: u32) {
		let style = style.line_height(b.h);
		let _ = self.run_clipped(|c| c.styled_text(b, label, &style, color));
	}

	fn text(&mut self, x: f32, y: f32, w: f32, h: f32, size: f32, bold: bool, color: u32, label: &str) {
		if h > 1. {
			self.styled(area(x, y, w, h), label, TextStyle::new(size).role(role(bold)), color);
		}
	}

	fn text_center(&mut self, b: Bounds, size: f32, bold: bool, color: u32, label: &str) {
		self.styled(b, label, TextStyle::new(size).role(role(bold)).align(Align::Center), color);
	}

	fn hit(&mut self, action: Action, b: Bounds) {
		if let Some(cb) = self.clip {
			let l = b.x.max(cb.x);
			let t = b.y.max(cb.y);
			let r = b.right().min(cb.right());
			let bot = b.bottom().min(cb.bottom());
			if r > l && bot > t {
				self.hits.push((action, area(l, t, r - l, bot - t)));
			}
		} else {
			self.hits.push((action, b));
		}
	}

	fn heading(&mut self, b: Bounds, size: f32, color: u32, label: &str) {
		self.styled(b, label, TextStyle::new(size).role(FontRole::Heading), color);
	}

	/// 幅で折り返して描いた時の高さ。
	fn block_h(&mut self, w: f32, text: &str, style: &TextStyle) -> f32 {
		self.fonts.fonts.text_extent(text, style, w).map_or(0., |(_, h)| h)
	}

	/// 幅で折り返す。入り切らない最後の行は、末尾を省く。
	fn block(&mut self, x: f32, y: f32, w: f32, text: &str, style: &TextStyle, color: u32) -> f32 {
		let h = self.block_h(w, text, style);
		let _ = self.run_clipped(|c| c.styled_text(area(x, y, w, h), text, style, color));
		h
	}

	/// 静かな板。
	fn plate(&mut self, b: Bounds, action: Action, solid: bool) {
		let p = self.p;
		let hot = self.is_hot(action);
		let fill = if self.is_down(action) {
			p.card_selected
		} else if hot {
			p.card_hover
		} else {
			p.card_elevated
		};
		self.rect(b, 12., fill, if solid || hot { 0.86 } else { 0.30 }, 0.);
		self.rect(b, 12., if hot { p.text_secondary } else { p.border }, 0.9, 1.);
	}

	/// 金は、いま必要な次の一手だけに使う。
	fn key_button(&mut self, b: Bounds, label: &str, action: Action, gold: bool) {
		if gold {
			let gk = self.p.gold_key;
			let hot = self.is_hot(action);
			let face = area(b.x, b.y + if self.is_down(action) { 1. } else { 0. }, b.w, b.h - 1.);
			if self.p.is_dark {
				self.glow(b, 13., 12., gk.face_bottom, 0.20);
			}
			self.grad(
				face,
				13.,
				if hot { mix_rgb(gk.face_top, 0xffffff, 0.2) } else { gk.face_top },
				gk.face_bottom,
				90.,
				1.,
			);
			self.text_center(face, 15., true, gk.ink, label);
		} else {
			self.plate(b, action, true);
			self.text_center(b, 13., true, self.p.text, label);
		}
		self.hit(action, b);
	}

	fn is_hot(&self, action: Action) -> bool {
		self.state.hovered == Some(action)
	}

	fn is_down(&self, action: Action) -> bool {
		self.state.pressed == Some(action)
	}

	fn brand_art(&mut self, dst: Bounds, radius: f32) {
		let p = self.p;
		self.glow(dst, radius, 10., p.key_primary, if p.is_dark { 0.24 } else { 0.16 });
		if let Some(art) = &self.state.brand {
			let rgba = art.rgba.as_slice();
			let w = art.width;
			let h = art.height;
			let clip = self.clip;
			let f = &mut self.fonts.fonts;
			let mut c = Canvas::new(self.pixels, self.stride, self.scale, f).expect("valid frame buffer");
			if let Some(cb) = clip {
				let _ = c.clipped(cb, |c| c.blit_rgba(rgba, w, h, dst, 255));
			} else {
				let _ = c.blit_rgba(rgba, w, h, dst, 255);
			}
		} else {
			self.rect(dst, radius, p.key_primary, 1., 0.);
		}
	}

	fn draw_atmosphere(&mut self, x: f32, y: f32, w: f32, h: f32) {
		let p = self.p;
		if p.richness == Richness::UnSimple {
			return;
		}
		// True 1-call elliptical radial gradients via UNUIT 2.0 `expressive`.
		let strength = (p.atmo.glow_strength as f32 / 255.) * if p.richness == Richness::UnRich { 0.42 } else { 0.22 };
		let glows = [
			(x + w * 0.16, y + h * 0.06, w * 0.48, h * 0.46, p.atmo.glow_a),
			(x + w * 0.86, y + h * 0.16, w * 0.44, h * 0.44, p.atmo.glow_b),
			(x + w * 0.56, y + h * 0.94, w * 0.46, h * 0.40, p.atmo.glow_c),
		];
		self.run_clipped(|c| {
			for (cx, cy, rx, ry, col) in glows {
				c.radial_gradient(cx, cy, rx.max(1.), ry.max(1.), col, strength, col, 0.);
			}
		});
	}
}

/// キーボードで選んでいる操作の枠。
fn draw_focus(ui: &mut Painter<'_>) {
	let Some(b) = ui
		.state
		.focused
		.and_then(|f| ui.hits.iter().rev().find(|(a, _)| *a == f))
		.map(|(_, b)| *b)
	else {
		return;
	};
	let ring = area(b.x - 3., b.y - 3., b.w + 6., b.h + 6.);
	ui.rect(ring, 14., ui.p.border_focus, 0.96, 2.);
}

/// `moved_only` は、前に描いた時から姿しか変わっていない印。
pub fn render(
	pixels: &mut [u32],
	width_px: usize,
	height_px: usize,
	scale: f32,
	fonts: &mut FontSet,
	state: &AppState,
	moved_only: bool,
) -> FrameOutput {
	let w = width_px as f32 / scale;
	let h = height_px as f32 / scale;
	let p = state.palette();
	let night = (state.tab == Tab::Home).then_some(!state.capturers.is_empty());
	// 判定時刻を揃え、静止画と追跡表示で人物や手の点列を作り直さない。
	let people = night.map(|_| state.people(std::time::Instant::now())).unwrap_or_default();
	let compass = people.len() == 1 && state.sky.calibration.is_none();
	let key: Key = (width_px, height_px, scale.to_bits(), p, night, compass);
	let mut previous = fonts.backdrop.scene.take();
	let scene = if moved_only && fonts.backdrop.key == Some(key) { previous.take() } else { None };
	let mut ui = Painter {
		pixels,
		stride: width_px,
		scale,
		fonts,
		p,
		state,
		hits: Vec::with_capacity(64),
		clip: None,
		region: None,
		list: None,
		caret: None,
	};
	let scene = match scene {
		Some(scene) => {
			ui.pixels.copy_from_slice(&scene.pixels);
			scene
		}
		None => {
			if ui.fonts.backdrop.key == Some(key) {
				ui.pixels.copy_from_slice(&ui.fonts.backdrop.pixels);
			} else {
				ui.fill_bg(p.bg);
				ui.draw_atmosphere(0., 0., w, h);
				if let Some(running) = night {
					let layout = sky::Layout::new(w, h, running);
					sky::draw_night(&mut ui, &layout, w, h);
					if compass {
						sky::compass(&mut ui, &layout);
					}
				}
				ui.fonts.backdrop.pixels = ui.pixels.to_vec();
				ui.fonts.backdrop.key = Some(key);
			}
			draw_header(&mut ui, w);
			let max_scroll = match state.tab {
				Tab::Home => {
					sky::draw_still(&mut ui, w, h, &people);
					0.
				}
				Tab::Sources => pages::sources(&mut ui, w, h),
				Tab::Settings => pages::preferences(&mut ui, w, h),
			};
			let mut pixels = previous.map(|s| s.pixels).filter(|p| p.len() == ui.pixels.len()).unwrap_or_default();
			pixels.clear();
			pixels.extend_from_slice(ui.pixels);
			Scene {
				pixels,
				hits: std::mem::take(&mut ui.hits),
				max_scroll,
				list: ui.list,
				caret: ui.caret,
			}
		}
	};
	ui.hits.clone_from(&scene.hits);
	match state.tab {
		Tab::Home => sky::draw_moving(&mut ui, w, h, &people),
		Tab::Sources => {
			if let Some(b) = pages::mirror_place(&ui, w, h) {
				sky::draw_mirror(&mut ui, b);
			}
		}
		Tab::Settings => {}
	}
	draw_toast(&mut ui, w, h);
	pages::ask(&mut ui, w, h);
	draw_focus(&mut ui);
	let out = FrameOutput {
		hits: ui.hits,
		max_scroll: scene.max_scroll,
		list_rect: scene.list.map(|(r, _)| r.bounds),
		list_max: scene.list.map_or(0., |(_, max)| max),
		caret: scene.caret,
	};
	ui.fonts.backdrop.scene = Some(scene);
	out
}

/// 全画面で共通の上部。U.N. Connect と同じ形にそろえてある。
fn draw_header(ui: &mut Painter<'_>, fw: f32) {
	let s = ui.state;
	let p = ui.p;
	ui.brand_art(area(32., 17., 30., 30.), 8.);
	ui.text(74., 17., 120., 30., 15., true, p.text, "U.N. Motion");
	let tab = |ui: &mut Painter<'_>, x: f32, tab: Tab, msg: Msg| -> f32 {
		let label = s.i18n.tr(msg);
		let active = s.tab == tab;
		let action = Action::Tab(tab);
		let w = ui.text_w(label, 14., active) + 30.;
		let color = if active || ui.is_hot(action) { p.text } else { p.text_secondary };
		ui.text(x + 15., 12., w, 40., 14., active, color, label);
		if active {
			ui.rect(area(x + 15., 47., w - 30., 2.), 1., p.text, 1., 0.);
		}
		ui.hit(action, area(x, 12., w, 40.));
		w
	};
	let mut x = 196.;
	for (t, msg) in [(Tab::Home, Msg::NavSky), (Tab::Sources, Msg::NavSources)] {
		x += tab(ui, x, t, msg);
	}
	let settings = ui.text_w(s.tr(Msg::NavSettings), 14., s.tab == Tab::Settings) + 30.;
	tab(ui, fw - 17. - settings, Tab::Settings, Msg::NavSettings);
}

fn draw_toast(ui: &mut Painter<'_>, fw: f32, fh: f32) {
	let Some(text) = ui.state.banner() else { return };
	let p = ui.p;
	let w = (ui.text_w(&text, 13., true) + 74.).min(fw - 64.);
	let b = area((fw - w) * 0.5, fh - 150., w, 50.);
	ui.glow(b, 12., 14., 0x000000, 0.3);
	ui.rect(b, 12., p.card_elevated, 1., 0.);
	ui.rect(b, 12., p.key_primary, 0.8, 1.1);
	ui.text(b.x + 18., b.y, b.w - 66., b.h, 13., true, p.text, &text);
	let close = area(b.right() - 42., b.y + 9., 32., 32.);
	ui.text_center(close, 16., false, p.text_secondary, "×");
	ui.hit(Action::DismissNote, close);
}
