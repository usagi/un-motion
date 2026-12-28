//! One window per app. The tray menu of a running avatar or capturer starts this program again
//! to bring the window back, so a second start shows the open window instead of adding another.

/// Show the window titled `title` if this app already has one on this desktop.
#[cfg(windows)]
pub fn show_existing(title: &str) -> bool {
	#[link(name = "user32")]
	unsafe extern "system" {
		fn FindWindowW(class: *const u16, title: *const u16) -> isize;
		fn ShowWindow(hwnd: isize, command: i32) -> i32;
		fn IsIconic(hwnd: isize) -> i32;
		fn SetForegroundWindow(hwnd: isize) -> i32;
	}
	const SW_SHOW: i32 = 5;
	const SW_RESTORE: i32 = 9;
	let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
	// winit's class name. Without it, a folder window of the same name would match.
	let (class, title) = (wide("Window Class"), wide(title));
	// SAFETY: both strings are NUL-terminated and outlive the call; the handle is checked.
	unsafe {
		let hwnd = FindWindowW(class.as_ptr(), title.as_ptr());
		if hwnd == 0 {
			return false;
		}
		ShowWindow(hwnd, if IsIconic(hwnd) != 0 { SW_RESTORE } else { SW_SHOW });
		SetForegroundWindow(hwnd);
	}
	true
}

#[cfg(not(windows))]
pub fn show_existing(_title: &str) -> bool {
	false
}
