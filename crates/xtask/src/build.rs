use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Result, bail};

use super::run_command;

#[derive(Debug)]
pub(super) struct Args {
	pub(super) release: bool,
	pub(super) target_dir: Option<PathBuf>,
}

pub(super) fn run_build(repo: &Path, raw_args: Vec<OsString>) -> Result<()> {
	let args = parse_args(raw_args)?;
	build_binaries_in(repo, args.release, args.target_dir.as_deref())
}

pub(super) fn parse_args(raw_args: Vec<OsString>) -> Result<Args> {
	let mut release = false;
	let mut target_dir = None;
	let mut iter = raw_args.into_iter();
	while let Some(arg) = iter.next() {
		match arg.to_string_lossy().as_ref() {
			"--release" => release = true,
			"--target-dir" => target_dir = Some(PathBuf::from(super::next_value(&mut iter, "--target-dir")?)),
			"--help" | "-h" | "help" => {
				print_usage();
				std::process::exit(0);
			}
			other => bail!("unknown build option: {other}"),
		}
	}
	Ok(Args { release, target_dir })
}

fn build_binaries_in(repo: &Path, release: bool, target_dir: Option<&Path>) -> Result<()> {
	let target = target_dir.map(|path| super::absolutize(repo, path));
	for package in ["un-motion-core", "un-motion-capturer", "un-motion"] {
		cargo_build_package(repo, release, package, package, target.as_deref())?;
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	#[test]
	fn explicit_target_directory_is_preserved_and_missing_value_rejected() {
		let args = super::parse_args(vec![
			"--release".into(),
			"--target-dir".into(),
			"target/candidate with spaces".into(),
		])
		.unwrap();
		assert!(args.release);
		assert_eq!(args.target_dir.unwrap(), std::path::PathBuf::from("target/candidate with spaces"));
		assert!(super::parse_args(vec!["--target-dir".into()]).is_err());
	}
}

fn cargo_build_package(repo: &Path, release: bool, package: &str, bin: &str, target_dir: Option<&Path>) -> Result<()> {
	let mut cmd = Command::new("cargo");
	cmd.current_dir(repo).arg("build");
	if let Some(path) = target_dir {
		cmd.arg("--target-dir").arg(path);
	}
	if release {
		cmd.arg("--release");
	}
	cmd.args(["-p", package, "--bin", bin]);
	run_command(
		&format!("cargo build{} -p {package} --bin {bin}", if release { " --release" } else { "" }),
		&mut cmd,
	)
}

fn print_usage() {
	eprintln!("usage: cargo xtask build [--release] [--target-dir PATH]");
}
