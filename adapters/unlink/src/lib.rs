//! Feed after the Capturer's modifiers and optional microphone mix.
use un_motion_frame_link::{
	Output, Result, link,
	motion::{
		MouthOrigin, Subject, UNMotionFrame,
		live::{Channel, Controls},
	},
};
pub struct Capturer(Output);
impl Capturer {
	pub fn new(sender: String, stream: Option<String>) -> Result<Self> {
		Ok(Self(Output::new(Subject::default(), sender, stream)?))
	}
	pub fn expose(&self, routes: &mut link::Routes, topic: &str) -> Result<()> {
		self.0.expose(routes, topic)
	}
	pub fn publish(&mut self, f: UNMotionFrame, controls: Controls) -> Result<u64> {
		if f.mouth.as_ref().is_some_and(|m| m.origin != MouthOrigin::Voice)
			|| controls.release.contains(&Channel::Speech)
			|| controls.lost.contains(&Channel::Speech)
		{
			return Err(std::io::ErrorKind::InvalidInput.into());
		}
		self.0.send(f, controls)
	}
	pub fn stop_parts(&mut self, parts: &[Channel]) -> Result<u64> {
		if parts.contains(&Channel::Speech) {
			return Err(std::io::ErrorKind::InvalidInput.into());
		}
		self.0.release(parts)
	}
}

pub use un_motion_profile_schema::ProfileRuntimeSettings;
/// Explicit local migration only. Never downgrade remote, multiplexed or dual-version routes.
pub fn from_profile(
	runtime: &ProfileRuntimeSettings,
	profile_id: &str,
	sender: String,
	routes: &mut link::Routes,
) -> Result<Option<Capturer>> {
	if runtime.zenoh_enabled != Some(true) {
		return Ok(None);
	}
	if runtime.zenoh_lan_enabled == Some(true)
		|| runtime.zenoh_plain_tcp_port.unwrap_or_default() != 0
		|| runtime.zenoh_v1_enabled == Some(true)
		|| runtime
			.zenoh_topic_mode
			.as_deref()
			.is_some_and(|m| !m.eq_ignore_ascii_case("frame"))
	{
		return Err(std::io::Error::new(
			std::io::ErrorKind::Unsupported,
			"explicit transport or topic mapping required",
		));
	}
	let topic = runtime.zenoh_key_expr.as_deref().unwrap_or_default().trim().trim_end_matches('/');
	let stream = runtime.zenoh_stream_id.as_deref().unwrap_or(profile_id);
	let out = Capturer::new(sender, Some(stream.into()))?;
	out.expose(routes, if topic.is_empty() { "un-motion/frame" } else { topic })?;
	Ok(Some(out))
}

impl Capturer {
	/// Disabled parts give up ownership. Occlusion and out-of-view merely lose observation.
	pub fn send_capture(&mut self, mut f: UNMotionFrame) -> Result<u64> {
		use un_motion_frame_link::motion::{Absence, live::Channel::*};
		let mut ctrl = Controls::default();
		macro_rules! disabled {($part:ident,$($channel:ident),+)=>{
 if f.parts.$part.absence==Some(Absence::Disabled){f.parts.$part=Default::default();f.$part=None;ctrl.release.extend([$($channel),+]);}
 }}
		disabled!(body, Body);
		disabled!(face, Head, Expressions);
		disabled!(eyes, Eyes);
		disabled!(left_hand, LeftHand);
		disabled!(right_hand, RightHand);
		self.publish(f, ctrl)
	}
}
