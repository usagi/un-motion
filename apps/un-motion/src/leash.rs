//! 窓が落ちた時に、本体も一緒に終わらせる。
//!
//! 本体を Windows のジョブに入れておく。窓のプロセスが消えるとジョブの取っ手が閉じ、
//! 窓が異常終了しても、カメラをつかんだ本体だけが残ることはない。

use std::process::Child;

#[cfg(windows)]
pub fn hold(child: &Child) -> std::io::Result<()> {
	use std::ffi::c_void;
	use std::os::windows::io::AsRawHandle;
	use std::sync::OnceLock;

	/// `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`。使うのは `flags` だけ。
	#[repr(C)]
	#[derive(Default)]
	struct Limits {
		process_time: i64,
		job_time: i64,
		flags: u32,
		min_set: usize,
		max_set: usize,
		active: u32,
		affinity: usize,
		priority: u32,
		scheduling: u32,
		io: [u64; 6],
		memory: [usize; 4],
	}
	const KILL_ON_JOB_CLOSE: u32 = 0x2000;
	const EXTENDED_LIMIT: i32 = 9;
	#[link(name = "kernel32")]
	unsafe extern "system" {
		fn CreateJobObjectW(security: *const c_void, name: *const u16) -> isize;
		fn SetInformationJobObject(job: isize, class: i32, info: *const c_void, size: u32) -> i32;
		fn AssignProcessToJobObject(job: isize, process: *mut c_void) -> i32;
	}

	/// 窓が終わるまで閉じない。閉じるのは OS に任せる。
	static JOB: OnceLock<isize> = OnceLock::new();
	let job = *JOB.get_or_init(|| {
		let limits = Limits {
			flags: KILL_ON_JOB_CLOSE,
			..Limits::default()
		};
		// SAFETY: 名前も権限も付けない作成と、大きさを正しく伝えた設定。
		unsafe {
			let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
			let size = size_of::<Limits>() as u32;
			if job != 0 && SetInformationJobObject(job, EXTENDED_LIMIT, (&raw const limits).cast(), size) != 0 {
				job
			} else {
				0
			}
		}
	});
	// SAFETY: `child` は生きている取っ手を持つ。
	if job != 0 && unsafe { AssignProcessToJobObject(job, child.as_raw_handle()) } != 0 {
		Ok(())
	} else {
		Err(std::io::Error::last_os_error())
	}
}

#[cfg(not(windows))]
pub fn hold(_child: &Child) -> std::io::Result<()> {
	Ok(())
}
