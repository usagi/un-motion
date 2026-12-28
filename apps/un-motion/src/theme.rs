//! UNArtDesign 1.2 + Decision 012 richness tiers + U.N. Motion Cobalt-Cyan palette system.
//!
//! Tri-polar theme separation across all three base themes:
//! - `金環蝕` (Annular Eclipse): Observatory Dark (cool deep navy + sharp annular gold)
//! - `月蝕` (Lunar Eclipse): Signature / Sapporo Night soul (cyan starlight + rose nebula + moonlight)
//! - `白夜` (Midnight Sun): Pure Subarctic Sunlight (warm ivory + apricot + sky blue, zero purple cast)

use un_artdesign_theme::Theme as ArtTheme;
pub use un_artdesign_theme::{Atmosphere, DialogCraft, GoldKey, Richness, SurfaceCraft};
use unuit_ui::software::mix_rgb;

/// User-selectable appearance preference persisted in `settings.toml` (`themeMode`).
/// Unknown values from newer versions are preserved verbatim without overwriting.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum ThemePreference {
	#[default]
	System,
	AnnularEclipse,
	MidnightSun,
	LunarEclipse,
	Unknown(String),
}

impl ThemePreference {
	/// Parse stored `themeMode`, mapping legacy `"dark"`/`"light"` to UNArtDesign 1.2 daily themes.
	pub fn from_stored(raw: Option<&str>) -> Self {
		match raw.map(str::trim) {
			None | Some("") | Some("system") => Self::System,
			Some("annular-eclipse") | Some("dark") => Self::AnnularEclipse,
			Some("midnight-sun") | Some("light") => Self::MidnightSun,
			Some("lunar-eclipse") => Self::LunarEclipse,
			Some(other) => Self::Unknown(other.to_string()),
		}
	}

	/// Canonical storage key. Legacy/unknown values remain intact.
	pub fn as_key(&self) -> &str {
		match self {
			Self::System => "system",
			Self::AnnularEclipse => "annular-eclipse",
			Self::MidnightSun => "midnight-sun",
			Self::LunarEclipse => "lunar-eclipse",
			Self::Unknown(raw) => raw.as_str(),
		}
	}

	pub fn resolve(&self, os_dark: Option<bool>) -> ThemeId {
		match self {
			Self::AnnularEclipse => ThemeId::AnnularEclipse,
			Self::MidnightSun => ThemeId::MidnightSun,
			Self::LunarEclipse => ThemeId::LunarEclipse,
			Self::System | Self::Unknown(_) => match os_dark {
				Some(false) => ThemeId::MidnightSun,
				Some(true) | None => ThemeId::AnnularEclipse,
			},
		}
	}
}

/// Resolved concrete UNArtDesign 1.2 theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeId {
	AnnularEclipse,
	MidnightSun,
	LunarEclipse,
}

/// Per-application accent identity harmonized with the shared base theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppKeyColor {
	pub primary: u32,
	pub bright: u32,
	pub cute: u32,
}

impl AppKeyColor {
	/// U.N. Motion: calm sapphire-blue companion palette (no neon cyan / hot pink).
	pub const UN_MOTION: Self = Self {
		primary: 0x5c8ce6,
		bright: 0x7ea6ec,
		cute: 0xe69c82,
	};

	/// U.N. Avatar reference (warm amber-coral).
	#[allow(dead_code)]
	pub const UN_AVATAR: Self = Self {
		primary: 0xffb34d,
		bright: 0xff6f4d,
		cute: 0xff75b7,
	};
}

/// Complete resolved visual tokens consumed by `ui.rs` and `icons.rs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedPalette {
	pub id: ThemeId,
	pub is_dark: bool,
	pub richness: Richness,
	pub atmo: Atmosphere,
	pub gold_key: GoldKey,
	pub craft: SurfaceCraft,
	pub dialog: DialogCraft,
	pub status_bg: u32,

	// Window & structural surfaces
	pub bg: u32,
	pub bg_top_glow: u32,
	pub sidebar: u32,
	pub sidebar_border: u32,
	pub card: u32,
	pub card_elevated: u32,
	pub card_hover: u32,
	pub card_selected: u32,
	pub input_bg: u32,
	pub divider: u32,
	pub border: u32,
	pub border_focus: u32,

	// Typography
	pub text: u32,
	pub text_secondary: u32,
	pub text_muted: u32,

	// Brand & key color accents
	pub key_primary: u32,
	pub key_bright: u32,
	pub key_soft: u32,
	pub on_key: u32,
	pub gold: u32,
	pub lilac: u32,
	pub cute_sparkle: u32,

	// Hero & cosmic motif
	pub hero_start: u32,
	pub hero_end: u32,
	pub sky_top: u32,
	pub sky_bottom: u32,
	pub ridge_far: u32,
	pub ridge_near: u32,
	pub orb_color: u32,

	// Semantic status
	pub live: u32,
	pub live_bg: u32,
	pub warning: u32,
	pub warning_bg: u32,
	pub danger: u32,
	pub danger_bg: u32,
}

impl ResolvedPalette {
	pub fn build(id: ThemeId, key: AppKeyColor, richness: Richness) -> Self {
		let is_rich = richness == Richness::UnRich;
		match id {
			ThemeId::AnnularEclipse => {
				let art = ArtTheme::AnnularEclipse;
				let s = art.base();
				let gold = art.gold();
				let atmo = art.atmosphere();
				let gold_key = art.gold_key();
				let craft = art.craft();
				let dialog = art.dialog();
				let bg = if is_rich { atmo.base } else { s.surface };
				let sidebar = mix_rgb(bg, 0x000000, 0.24);
				let card = if is_rich { craft.panel } else { mix_rgb(bg, s.boundary, 0.12) };
				let card_elevated = if is_rich {
					craft.panel_raised
				} else {
					mix_rgb(bg, s.boundary, 0.19)
				};
				let key_primary = 0x6794e8;
				let key_bright = 0x84abf0;
				Self {
					id,
					is_dark: true,
					richness,
					atmo,
					gold_key,
					craft,
					dialog,
					status_bg: mix_rgb(card, s.text, 0.08),
					bg,
					bg_top_glow: mix_rgb(bg, atmo.glow_a, 0.42),
					sidebar,
					sidebar_border: if is_rich { craft.edge } else { mix_rgb(bg, s.boundary, 0.27) },
					card,
					card_elevated,
					card_hover: mix_rgb(card_elevated, atmo.glow_a, 0.22),
					card_selected: if is_rich {
						craft.selection_fill
					} else {
						mix_rgb(card_elevated, key_primary, 0.22)
					},
					input_bg: mix_rgb(bg, 0x000000, 0.20),
					divider: if is_rich {
						mix_rgb(craft.edge, atmo.header_hairline, 0.22)
					} else {
						mix_rgb(bg, s.boundary, 0.25)
					},
					border: if is_rich { craft.edge } else { mix_rgb(bg, s.boundary, 0.32) },
					border_focus: gold,
					text: s.text,
					text_secondary: s.secondary,
					text_muted: s.boundary,
					key_primary,
					key_bright,
					key_soft: mix_rgb(bg, key_primary, 0.20),
					on_key: mix_rgb(bg, 0x000000, 0.30),
					gold,
					lilac: s.focus,
					cute_sparkle: key.cute,
					hero_start: mix_rgb(card_elevated, atmo.glow_a, 0.32),
					hero_end: mix_rgb(card, atmo.glow_c, 0.20),
					sky_top: sidebar,
					sky_bottom: mix_rgb(card, atmo.glow_a, 0.24),
					ridge_far: mix_rgb(card_elevated, atmo.glow_b, 0.25),
					ridge_near: mix_rgb(bg, 0x000000, 0.34),
					orb_color: gold,
					live: 0x86bc96,
					live_bg: mix_rgb(bg, 0x86bc96, 0.14),
					warning: 0xffc66d,
					warning_bg: mix_rgb(bg, 0xffc66d, 0.18),
					danger: 0xff7582,
					danger_bg: mix_rgb(bg, 0xff7582, 0.18),
				}
			}
			ThemeId::MidnightSun => {
				let art = ArtTheme::MidnightSun;
				let s = art.base();
				let atmo = art.atmosphere();
				let gold_key = art.gold_key();
				let craft = art.craft();
				let dialog = art.dialog();
				let accent_warm = craft.selection_bar;
				let bg = if is_rich { atmo.base } else { s.surface };
				// Keep Midnight Sun pure sunlit ivory / sky / apricot with zero purple cast.
				let sidebar = mix_rgb(bg, craft.edge, 0.22);
				let card = if is_rich { craft.panel } else { mix_rgb(bg, 0xffffff, 0.85) };
				let card_elevated = if is_rich { craft.panel_raised } else { mix_rgb(bg, 0xffffff, 0.52) };
				let key_primary = 0x2a5cb8;
				let key_bright = 0x3b6dc7;
				Self {
					id,
					is_dark: false,
					richness,
					atmo,
					gold_key,
					craft,
					dialog,
					status_bg: mix_rgb(card, s.text, 0.05),
					bg,
					bg_top_glow: mix_rgb(bg, atmo.glow_a, 0.30),
					sidebar,
					sidebar_border: craft.edge,
					card,
					card_elevated,
					card_hover: mix_rgb(bg, atmo.glow_a, 0.22),
					card_selected: if is_rich {
						craft.selection_fill
					} else {
						mix_rgb(card, atmo.glow_a, 0.28)
					},
					input_bg: mix_rgb(bg, 0xffffff, 0.72),
					divider: craft.edge,
					border: craft.edge,
					border_focus: accent_warm,
					text: s.text,
					text_secondary: mix_rgb(s.secondary, s.text, 0.16),
					text_muted: mix_rgb(s.text, craft.edge, 0.52),
					key_primary,
					key_bright,
					key_soft: mix_rgb(bg, atmo.glow_b, 0.28),
					on_key: 0xffffff,
					gold: accent_warm,
					lilac: accent_warm,     // Warm bronze-amber (zero purple cast in Midnight Sun)
					cute_sparkle: 0xc2543a, // Warm coral-apricot sparkle
					hero_start: mix_rgb(card, atmo.glow_a, 0.34),
					hero_end: mix_rgb(card, atmo.glow_b, 0.32),
					sky_top: mix_rgb(sidebar, atmo.glow_b, 0.22),
					sky_bottom: mix_rgb(bg, atmo.glow_a, 0.28),
					ridge_far: mix_rgb(bg, atmo.glow_b, 0.36),
					ridge_near: mix_rgb(bg, craft.edge, 0.50),
					orb_color: gold_key.face_bottom,
					live: 0x3d7a4c,
					live_bg: mix_rgb(bg, 0x3d7a4c, 0.12),
					warning: 0x9b5a00,
					warning_bg: mix_rgb(bg, atmo.glow_a, 0.46),
					danger: 0xbe2b41,
					danger_bg: mix_rgb(bg, 0xff7582, 0.22),
				}
			}
			ThemeId::LunarEclipse => {
				let art = ArtTheme::LunarEclipse;
				let s = art.base();
				let detail = art.detail();
				let gold = art.gold();
				let atmo = art.atmosphere();
				let gold_key = art.gold_key();
				let craft = art.craft();
				let dialog = art.dialog();
				let bg = if is_rich { atmo.base } else { s.surface };
				let sidebar = mix_rgb(bg, 0x000000, 0.24);
				let card = if is_rich { craft.panel } else { mix_rgb(bg, s.boundary, 0.14) };
				let card_elevated = if is_rich {
					craft.panel_raised
				} else {
					mix_rgb(bg, s.boundary, 0.22)
				};
				let key_primary = 0x729ceb;
				let key_bright = 0x8eb4f4;
				Self {
					id,
					is_dark: true,
					richness,
					atmo,
					gold_key,
					craft,
					dialog,
					status_bg: mix_rgb(card, detail.surface, 0.08),
					bg,
					bg_top_glow: mix_rgb(bg, atmo.glow_a, 0.36),
					sidebar,
					sidebar_border: if is_rich { craft.edge } else { mix_rgb(bg, s.boundary, 0.25) },
					card,
					card_elevated,
					card_hover: mix_rgb(card_elevated, atmo.glow_b, 0.20),
					card_selected: if is_rich {
						craft.selection_fill
					} else {
						mix_rgb(card_elevated, key_primary, 0.22)
					},
					input_bg: mix_rgb(bg, 0x000000, 0.18),
					divider: if is_rich {
						mix_rgb(craft.edge, atmo.header_hairline, 0.24)
					} else {
						mix_rgb(bg, s.boundary, 0.26)
					},
					border: if is_rich { craft.edge } else { mix_rgb(bg, s.boundary, 0.36) },
					border_focus: gold,
					text: detail.surface,
					text_secondary: s.secondary,
					text_muted: s.boundary,
					key_primary,
					key_bright,
					key_soft: mix_rgb(bg, key_primary, 0.22),
					on_key: mix_rgb(bg, 0x000000, 0.32),
					gold,
					lilac: s.focus,
					cute_sparkle: key.cute,
					hero_start: mix_rgb(card_elevated, atmo.glow_a, 0.30),
					hero_end: mix_rgb(card, atmo.glow_b, 0.28),
					sky_top: sidebar,
					sky_bottom: mix_rgb(bg, atmo.glow_a, 0.22),
					ridge_far: mix_rgb(card_elevated, atmo.glow_b, 0.22),
					ridge_near: mix_rgb(bg, 0x000000, 0.36),
					orb_color: mix_rgb(gold, detail.surface, 0.35),
					live: 0x8ec497,
					live_bg: mix_rgb(bg, 0x8ec497, 0.14),
					warning: 0xffcf70,
					warning_bg: mix_rgb(bg, 0xffcf70, 0.18),
					danger: 0xff8598,
					danger_bg: mix_rgb(bg, 0xff8598, 0.18),
				}
			}
		}
	}
}

/// Detect Windows dark mode preference via `AppsUseLightTheme` registry value.
#[cfg(windows)]
pub fn detect_os_dark_mode() -> Option<bool> {
	#[link(name = "advapi32")]
	unsafe extern "system" {
		fn RegGetValueW(
			hkey: isize,
			subkey: *const u16,
			value: *const u16,
			flags: u32,
			pdw_type: *mut u32,
			pv_data: *mut u8,
			pcb_data: *mut u32,
		) -> i32;
	}
	const HKEY_CURRENT_USER: isize = -0x7fff_ffff; // 0x8000_0001u32 as i32 as isize
	const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
	let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
		.encode_utf16()
		.collect();
	let value: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
	let mut data: u32 = 0;
	let mut size: u32 = std::mem::size_of::<u32>() as u32;
	let status = unsafe {
		RegGetValueW(
			HKEY_CURRENT_USER,
			subkey.as_ptr(),
			value.as_ptr(),
			RRF_RT_REG_DWORD,
			std::ptr::null_mut(),
			(&mut data as *mut u32).cast::<u8>(),
			&mut size,
		)
	};
	if status == 0 { Some(data == 0) } else { None }
}

#[cfg(not(windows))]
pub fn detect_os_dark_mode() -> Option<bool> {
	None
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn parses_legacy_and_preserves_unknown() {
		assert_eq!(ThemePreference::from_stored(None), ThemePreference::System);
		assert_eq!(ThemePreference::from_stored(Some("dark")), ThemePreference::AnnularEclipse);
		assert_eq!(ThemePreference::from_stored(Some("light")), ThemePreference::MidnightSun);
		assert_eq!(ThemePreference::from_stored(Some("lunar-eclipse")), ThemePreference::LunarEclipse);
		let future = ThemePreference::from_stored(Some("solar-flare-v3"));
		assert_eq!(future, ThemePreference::Unknown("solar-flare-v3".into()));
		assert_eq!(future.as_key(), "solar-flare-v3");
		assert_eq!(future.resolve(Some(true)), ThemeId::AnnularEclipse);
		assert_eq!(future.resolve(Some(false)), ThemeId::MidnightSun);
	}

	#[test]
	fn builds_all_three_palettes_with_distinct_backgrounds() {
		let a = ResolvedPalette::build(ThemeId::AnnularEclipse, AppKeyColor::UN_MOTION, Richness::UnRich);
		let m = ResolvedPalette::build(ThemeId::MidnightSun, AppKeyColor::UN_MOTION, Richness::UnRich);
		let l = ResolvedPalette::build(ThemeId::LunarEclipse, AppKeyColor::UN_MOTION, Richness::UnRich);
		assert!(a.is_dark);
		assert!(!m.is_dark);
		assert!(l.is_dark);
		if ArtTheme::AnnularEclipse.base().surface != ArtTheme::LunarEclipse.base().surface {
			assert_ne!(a.bg, l.bg);
			assert_ne!(a.atmo.glow_a, l.atmo.glow_a);
		}
		assert_ne!(a.bg, m.bg);
		assert_eq!(a.bg, a.atmo.base);
		assert_eq!(m.bg, m.atmo.base);
		assert_eq!(l.bg, l.atmo.base);
	}
}
