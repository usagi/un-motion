use std::time::Duration;
use un_motion_lipsync::{Mouth, MouthMixer};
const AA: Mouth = Mouth {
	vowels: [0.8, 0., 0., 0., 0.],
	closure: 0.,
};
fn ms(t: u64) -> Duration {
	Duration::from_millis(t)
}

#[test]
fn opposite_pose_mid_fade_is_continuous_on_both_paths() {
	let mut m = MouthMixer::default();
	m.observe(ms(0), ms(0), [1.]);
	m.observe(ms(10), ms(10), [0.9]);
	assert_eq!(m.sample(ms(10)).tracked, [0.9]);
	let old = m.sample(ms(150));
	m.observe(ms(150), ms(150), [0.]);
	assert_eq!(old, m.sample(ms(150)));
	let mut previous = old.tracked[0];
	for i in 151..=199 {
		let next = m.sample(ms(i)).tracked[0];
		assert!(next <= previous);
		previous = next;
	}
	m.observe(ms(200), ms(200), [0.]);
	assert_eq!(m.sample(ms(250)).tracked, [0.]);
	m.reset();
	m.observe_audio(ms(0), ms(0), AA);
	let old = m.sample(ms(90));
	m.observe_audio(
		ms(90),
		ms(90),
		Mouth {
			closure: 1.,
			..Mouth::default()
		},
	);
	assert_eq!(old, m.sample(ms(90)));
	m.observe_audio(
		ms(140),
		ms(140),
		Mouth {
			closure: 1.,
			..Mouth::default()
		},
	);
	assert_eq!(m.sample(ms(190)).speech.closure, 1.);
}
#[test]
fn observed_zero_suppresses_audio_until_timeout() {
	let mut m = MouthMixer::default();
	assert!(m.observe_audio(ms(0), ms(0), AA));
	assert!(m.observe(ms(0), ms(0), [0.]));
	for i in 0..=200 {
		let t = ms(i);
		m.observe_audio(t, t, AA);
		let r = m.sample(t);
		if i <= 100 {
			assert_eq!(r.speech, Mouth::default());
		}
		assert!((r.merged_a(0).unwrap() - 0.8 * ((i as f32 - 100.) / 100.).clamp(0., 1.)).abs() < 1e-5);
	}
}
#[test]
fn first_contact_and_recovery_are_independent_of_delivery_order() {
	for first in [true, false] {
		let mut m = MouthMixer::default();
		m.observe_audio(ms(0), ms(0), AA);
		for i in (10..=600).step_by(10) {
			let t = ms(i);
			if first {
				m.observe_audio(t, t, AA);
			}
			if (50..=180).contains(&i) || i >= 420 {
				m.observe(t, t, [0.9, 0.1]);
			}
			if !first {
				m.observe_audio(t, t, AA);
			}
			let r = m.sample(t);
			if [50, 380, 420].contains(&i) {
				assert_eq!(r.tracked_weight, 0.);
			}
			if [150, 280, 520].contains(&i) {
				assert_eq!(r.tracked_weight, 1.);
			}
			assert!((0.79999..=0.90001).contains(&r.merged_a(0).unwrap()));
			assert!(r.merged_a(2).is_none());
		}
	}
}
#[test]
fn invalid_and_replayed_frames_do_not_refresh() {
	let mut m = MouthMixer::default();
	assert!(m.observe(ms(10), ms(10), [0.7]));
	for (now, stamp, v) in [(20, 10, 0.), (21, 5, 0.), (30, 31, 0.), (40, 40, f32::NAN), (150, 50, 0.)] {
		assert!(!m.observe(ms(now), ms(stamp), [v]));
	}
	assert_eq!(m.sample(ms(210)).tracked, [0.]);
}
#[test]
fn explicit_stop_blocks_late_audio_without_resetting_tracking() {
	let mut m = MouthMixer::default();
	m.observe(ms(0), ms(0), [0.5]);
	m.observe_audio(ms(0), ms(0), AA);
	m.stop_audio(ms(10));
	assert_eq!(m.sample(ms(20)).tracked, [0.5]);
	assert!(!m.observe_audio(ms(21), ms(9), AA));
	assert!(m.observe_audio(ms(300), ms(300), AA));
	m.stop_audio(ms(250));
	assert_eq!(m.sample(ms(300)).speech, AA);
	m.reset();
	assert_eq!(m.sample(ms(301)).speech, Mouth::default());
}
#[test]
fn lost_audio_goes_neutral_then_returns_gradually() {
	let mut m = MouthMixer::<1>::default();
	m.observe_audio(ms(0), ms(0), AA);
	assert_eq!(m.sample(ms(60)).speech, AA);
	assert_eq!(m.sample(ms(160)).speech, Mouth::default());
	assert!(!m.observe_audio(ms(180), ms(180), Mouth { closure: 1., ..AA }));
	assert!(m.observe_audio(ms(200), ms(200), AA));
	assert_eq!(m.sample(ms(200)).speech, Mouth::default());
	assert_eq!(m.sample(ms(250)).speech.vowels[0], 0.4);
}

#[test]
fn slow_render_ticks_preserve_live_audio_but_do_not_extend_loss() {
	let mut mixer = MouthMixer::<1>::default();
	for tick in [0, 67, 134, 234] {
		assert!(mixer.observe_playback_frame(ms(tick), AA));
		assert_eq!(mixer.sample(ms(tick)).speech, AA);
	}
	assert_eq!(mixer.sample(ms(394)).speech, Mouth::default());
	assert!(!mixer.observe_audio(ms(400), ms(330), AA));
	assert!(mixer.observe_playback_frame(ms(401), AA));
	assert_eq!(mixer.sample(ms(401)).speech, Mouth::default());
}

#[test]
fn returning_frame_does_not_take_an_extra_step_toward_audio() {
	for (gap, previous, expected) in [
		(100, 83, 1.0),
		(117, 100, 1.0),
		(150, 133, 0.67),
		(150, 50, 0.5), // render stall
		(200, 183, 0.0),
		(500, 483, 0.0),
	] {
		let mut m = MouthMixer::default();
		assert!(m.observe_tracking_frame(ms(0), None, [0.]));
		m.observe_playback_frame(ms(previous), AA);
		m.observe_playback_frame(ms(gap), AA);
		assert!(m.observe_tracking_frame(ms(gap), Some(ms(previous)), [0.]));
		let r = m.sample(ms(gap));
		assert!((r.tracked_weight - expected).abs() < 1e-5);
		assert!((r.speech.vowels[0] - 0.8 * (1. - expected)).abs() < 1e-5);
		assert!(!m.observe_tracking_frame(ms(gap), Some(ms(previous)), [1.]));
		assert_eq!(r, m.sample(ms(gap)));
		assert_eq!(m.sample(ms(gap + 100)).tracked_weight, 1.);
	}
}

#[test]
fn short_reacquisition_gap_preserves_closed_pose_for_the_entire_ramp() {
	let mut m = MouthMixer::default();
	m.observe(ms(0), ms(0), [0.]);
	m.observe_playback_frame(ms(0), AA);
	for t in (500..=700).step_by(20) {
		m.observe_tracking_frame(ms(t), Some(ms(t - 20)), [0.]);
		m.observe_playback_frame(ms(t), AA);
	}
	let mut prev = ms(800);
	let start = ms(700) + Duration::from_micros(116_800);
	assert_eq!(m.sample(prev).tracked_weight, 1.);
	for i in 0..=6 {
		let now = start + Duration::from_nanos(i * 1_000_000_000 / 60);
		m.observe_playback_frame(now, AA);
		assert!(m.observe_tracking_frame(now, Some(prev), [0.]));
		assert_eq!(m.sample(now).tracked_weight, 1.);
		assert_eq!(m.sample(now).speech, Mouth::default());
		prev = now;
	}
}
