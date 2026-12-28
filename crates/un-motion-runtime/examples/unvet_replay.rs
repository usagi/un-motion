//! Isolated UNVET direct_unm replay. The port argument names a private IPC test group.
use un_motion_frame::{MotionSignal, MotionSignalValue, SampleState, UNMotionFrame};
use un_motion_frame_zenoh::{
	ZenohSessionBackend,
	local::{self, Place, Role},
};
use un_motion_runtime::{ZenohOutputConfig, ZenohOutputWorker};
fn main() {
	let port: u16 = std::env::args().nth(1).unwrap().parse().unwrap();
	assert_ne!(port, 0);
	let place = Place::new(format!("unvet-replay-{port}"), 2).unwrap();
	let backend = ZenohSessionBackend::from_session(local::open_in(&place, &[], Role::Sender, None).unwrap().session);
	let mut worker = ZenohOutputWorker::with_backend(ZenohOutputConfig::new("unvet/p31").with_stream_id("P31-UNM"), backend);
	println!("ready");
	let mut seq = 0;
	for line in std::io::stdin().lines() {
		let value: f32 = line.unwrap().parse().unwrap();
		seq += 1;
		let mut f = UNMotionFrame::new(seq);
		f.header.frame_timestamp_ns = seq * 20000000;
		f.header.capture_timestamp_ns = seq * 20000000;
		for (name, x) in [("head.yaw", value), ("head.pitch", 0.), ("head.roll", 0.)] {
			f.signals.push(MotionSignal {
				name: name.to_owned(),
				value: MotionSignalValue::Scalar(x),
				confidence: 1.,
				source_index: None,
				state: SampleState::Valid,
			});
		}
		worker.send_frame(f.into()).unwrap();
		println!("sent");
	}
}
