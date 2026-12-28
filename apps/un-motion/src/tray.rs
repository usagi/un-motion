//! Pure-Rust native system tray controller (`tray-icon` + `muda`, zero Tauri/WebView).

use crate::backend::AppEvent;
use crate::i18n::{I18n, Msg};
use crate::icons::BrandArt;
use muda::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon as TrayIconImage, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use winit::event_loop::EventLoopProxy;

pub struct TrayController {
	icon: Option<TrayIcon>,
	locale_key: String,
	/// 印と吹き出しで伝えている困りごと。
	trouble: Option<String>,
}

impl TrayController {
	pub fn new(proxy: EventLoopProxy<AppEvent>) -> Self {
		let p_menu = proxy.clone();
		let show_id = MenuId::new("unm.show");
		let stop_id = MenuId::new("unm.stop_all");
		let quit_id = MenuId::new("unm.quit");
		MenuEvent::set_event_handler(Some(move |ev: MenuEvent| {
			if ev.id == show_id {
				let _ = p_menu.send_event(AppEvent::TrayShow);
			} else if ev.id == stop_id {
				let _ = p_menu.send_event(AppEvent::TrayStopAll);
			} else if ev.id == quit_id {
				let _ = p_menu.send_event(AppEvent::Quit);
			}
		}));
		TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| {
			if let TrayIconEvent::Click {
				button: MouseButton::Left,
				button_state: MouseButtonState::Up,
				..
			} = ev
			{
				let _ = proxy.send_event(AppEvent::TrayShow);
			}
		}));
		Self {
			icon: None,
			locale_key: String::new(),
			trouble: None,
		}
	}

	/// 困っている間は、絵に赤い印を付け、重ねると理由が読めるようにする。
	pub fn warn(&mut self, trouble: Option<String>, brand: Option<&BrandArt>) {
		if trouble != self.trouble {
			self.trouble = trouble;
			self.show_trouble(brand);
		}
	}

	fn show_trouble(&self, brand: Option<&BrandArt>) {
		let Some(icon) = &self.icon else { return };
		let tip = match &self.trouble {
			// 吹き出しは 127 字まで。
			Some(text) => format!("U.N. Motion - {text}").chars().take(120).collect(),
			None => "U.N. Motion".to_string(),
		};
		let _ = icon.set_tooltip(Some(tip));
		if let Some(image) = brand.and_then(|art| picture(art, self.trouble.is_some())) {
			let _ = icon.set_icon(Some(image));
		}
	}

	/// Windows の通知を出す。隅の絵がなければ何もしない。
	#[cfg(windows)]
	pub fn notify(&self, text: &str) {
		use windows_sys::Win32::UI::Shell::{NIF_INFO, NIIF_WARNING, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW};
		let Some(icon) = &self.icon else { return };
		// SAFETY: 数値と配列だけの構造体で、すべて 0 が正しい初期値。
		let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
		data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
		data.hWnd = icon.window_handle();
		data.uFlags = NIF_INFO;
		data.dwInfoFlags = NIIF_WARNING;
		write_wide(&mut data.szInfoTitle, "U.N. Motion");
		write_wide(&mut data.szInfo, text);
		// 絵の番号は部品の中で決まり、外からは読めない。小さい順に試し、受け取られた所で止める。
		for id in 1..=64 {
			data.uID = id;
			// SAFETY: 大きさを伝えた、この関数の中で生きている構造体。
			if unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) } != 0 {
				return;
			}
		}
	}

	#[cfg(not(windows))]
	pub fn notify(&self, _text: &str) {}

	pub fn sync(&mut self, enabled: bool, brand: Option<&BrandArt>, i18n: &I18n) {
		if !enabled {
			self.icon = None;
			return;
		}
		let loc = i18n.active_locale().to_string();
		if self.icon.is_some() && self.locale_key == loc {
			return;
		}
		let menu = Menu::new();
		let show_label = if i18n.is_japanese() {
			"U.N. Motion を表示"
		} else {
			"Show U.N. Motion"
		};
		let quit_label = if i18n.is_japanese() { "終了" } else { "Quit" };
		let _ = menu.append(&MenuItem::with_id("unm.show", show_label, true, None));
		let _ = menu.append(&MenuItem::with_id("unm.stop_all", i18n.tr(Msg::AppStopAll), true, None));
		let _ = menu.append(&PredefinedMenuItem::separator());
		let _ = menu.append(&MenuItem::with_id("unm.quit", quit_label, true, None));

		let mut builder = TrayIconBuilder::new().with_menu(Box::new(menu)).with_tooltip("U.N. Motion");
		if let Some(art) = brand
			&& let Some(img) = picture(art, false)
		{
			builder = builder.with_icon(img);
		}
		if let Ok(tray) = builder.build() {
			self.icon = Some(tray);
			self.locale_key = loc;
			if self.trouble.is_some() {
				self.show_trouble(brand);
			}
		}
	}
}

fn picture(art: &BrandArt, warn: bool) -> Option<TrayIconImage> {
	let mut rgba = art.rgba.clone();
	if warn {
		let (w, h) = (art.width as f32, art.height as f32);
		let r = w.min(h) * 0.27;
		for (i, px) in rgba.chunks_exact_mut(4).enumerate() {
			let (x, y) = ((i % art.width) as f32 + 0.5, (i / art.width) as f32 + 0.5);
			let away = (x - (w - r)).hypot(y - (h - r));
			if away < r {
				px.copy_from_slice(if away < r * 0.78 {
					&[230, 48, 60, 255]
				} else {
					&[255, 255, 255, 255]
				});
			}
		}
	}
	TrayIconImage::from_rgba(rgba, art.width as u32, art.height as u32).ok()
}

/// 終わりの 0 を残して詰める。入り切らない分は落とす。
#[cfg(windows)]
fn write_wide(to: &mut [u16], text: &str) {
	let room = to.len() - 1;
	for (slot, unit) in to[..room].iter_mut().zip(text.encode_utf16()) {
		*slot = unit;
	}
}
