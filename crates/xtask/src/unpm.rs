//! The U.N. Motion package: the app window, the capturer, with the recognition model inside.

use crate::unpm_pack::{self as pack, App, Options};
use anyhow::{Result, ensure};
use std::ffi::OsString;
use std::fs;
use std::path::Path;

/// The published capturer must have no way to write a camera picture to a file.
fn no_picture_writer(program: &[u8]) -> Result<()> {
	for mark in ["UN_MOTION_DIRECTSHOW_DUMP_FRAME_DIR", "/api/runtime/analysis-extras"] {
		ensure!(
			!program.windows(mark.len()).any(|w| w == mark.as_bytes()),
			"un-motion-capturer.exe can write camera pictures ({mark}). Build it without `diagnostic-images`."
		);
	}
	Ok(())
}

pub fn make_unpm_package(repo: &Path, args: Vec<OsString>) -> Result<()> {
	let o = Options::parse(repo, env!("CARGO_PKG_VERSION"), args)?;
	if !o.skip_build {
		pack::run(pack::cargo(repo, "un-motion", &o.target, "3")?.args(["-p", "un-motion", "-p", "un-motion-capturer"]))?;
	}
	no_picture_writer(&fs::read(o.program("un-motion-capturer.exe"))?)?;
	let app = App {
		id: "un-motion",
		repository: "usagi/un-motion",
		files: vec![
			("un-motion.exe", o.program("un-motion.exe")),
			("un-motion-capturer.exe", o.program("un-motion-capturer.exe")),
			("LICENSE", repo.join("LICENSE")),
		],
		docs: &[
			("README.md", "README.md"),
			("manual.ja.md", "docs/manual.ja.md"),
			("manual.en.md", "docs/manual.en.md"),
			("manual-home.png", "docs/images/manual-home.png"),
			("manual-sources.png", "docs/images/manual-sources.png"),
		],
		projects: &["apps/un-motion", "crates/un-motion-capturer"],
		notices: [
			"THIRD_PARTY_NOTICES.md",
			"LICENSES/MediaPipe-Apache-2.0.txt",
			"LICENSES/ccap-rs-MIT.txt",
			"apps/un-motion/LICENSE.unuit",
		]
		.map(Into::into)
		.into(),
	};
	pack::package(repo, &app, &o)?;
	Ok(())
}
