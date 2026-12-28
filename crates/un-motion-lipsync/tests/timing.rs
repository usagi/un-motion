use un_motion_lipsync::{Estimator, LipTrack, Mouth};

#[test]
fn timed_vowels_keep_energy_and_crossfade_without_reopening_contacts() {
	let t = LipTrack::from_japanese([("i", 1600), ("u", 3200), ("p", 4000), ("o", 5600)], 5600).unwrap();
	assert_eq!(t.apply_visemes(800, OPEN).vowels, [0., 0.6, 0., 0., 0.]);
	assert_eq!(t.apply_visemes(1600, OPEN).vowels, [0., 0.3, 0.3, 0., 0.]);
	assert_eq!(t.apply_visemes(3210, OPEN).vowels, [0.; 5]);
	assert_eq!(t.apply_visemes(4700, OPEN).vowels, [0., 0., 0., 0., 0.6]);
	assert_eq!(t.apply_visemes(800, Mouth::default()), Mouth::default());
	assert_eq!(t.apply_visemes(5600, OPEN), Mouth::default());
	assert_eq!(t.apply(800, OPEN).vowels, OPEN.vowels);
}

const OPEN: Mouth = Mouth {
	vowels: [0.6, 0., 0., 0., 0.],
	closure: 0.24,
};

#[test]
fn timed_contacts_override_acoustics_without_feedback() {
	for ph in ["m", "p", "b", "my", "py", "by"] {
		let track = LipTrack::from_japanese([("i", 1600), (ph, 2400), ("a", 4000)], 4000).unwrap();
		for t in [1600, 1800, 2399] {
			assert_eq!(
				track.apply(t, OPEN),
				Mouth {
					closure: 1.,
					..Mouth::default()
				}
			);
		}
		assert_eq!(track.apply(1440, OPEN).closure, 0.5);
		assert_eq!(track.apply(2559, OPEN).closure, 0.5);
		assert_eq!(track.apply(2800, OPEN).vowels, OPEN.vowels);
		assert_eq!(track.apply(0, OPEN).closure, 0.);
		assert_eq!(track.apply(4000, OPEN), Mouth::default());
	}
}

#[test]
fn geminate_uses_following_place_of_articulation() {
	for ph in ["p", "k", "n", "t"] {
		let track = LipTrack::from_japanese([("a", 1000), ("cl", 2000), (ph, 3000)], 3000).unwrap();
		assert_eq!(track.apply(1500, OPEN).closure, if ph == "p" { 1. } else { 0. });
	}
}

#[test]
fn reject_mismatched_timeline() {
	for ends in [[0, 320], [160, 160], [200, 160], [160, 319], [160, 321]] {
		assert!(LipTrack::from_japanese([("m", ends[0]), ("a", ends[1])], 320).is_none());
	}
	assert!(LipTrack::from_japanese([("", 320)], 320).is_none());
	assert!(LipTrack::from_japanese([], 0).is_none());
}

#[test]
fn brief_drop_narrows_without_forcing_lip_contact() {
	let mut e = Estimator::default();
	let tone: Vec<_> = (0..3200).map(|i| (i as f32 * 0.27).sin() * 0.5).collect();
	e.push(&tone, |_, _| {});
	let mut frames = Vec::new();
	e.push(&[0.; 3200], |_, m| frames.push(m));
	let narrowed = frames.iter().find(|m| m.closure > 0.).unwrap();
	assert!(narrowed.vowels.iter().sum::<f32>() > 0.05);
	assert!(frames.iter().all(|m| m.closure <= 0.36));
	assert_eq!(*frames.last().unwrap(), Mouth::default());
}

#[test]
fn short_contact_survives_every_cursor_phase_without_changing_long_contacts() {
	let t = LipTrack::from_japanese([("a", 4016), ("m", 4384), ("o", 6000), ("b", 7200), ("u", 8000)], 8000).unwrap();
	for step in [533, 534, 600, 640] {
		for phase in 0..step {
			assert!(
				(phase..8000)
					.step_by(step as usize)
					.any(|i| i < 5000 && t.apply_frame(i, OPEN, 640).closure == 1.)
			);
		}
	}
	for i in 5000..=8000 {
		assert_eq!(t.apply_frame(i, OPEN, 640), t.apply_visemes(i, OPEN));
	}
	assert_eq!(t.apply_frame(u64::MAX, OPEN, 640), Mouth::default());
}
