use un_motion_lipsync::{Estimator, HOP, Mouth, SAMPLE_RATE};
fn tone(n: usize) -> Vec<f32> {
	(0..n)
		.map(|i| (std::f32::consts::TAU * 700. * i as f32 / SAMPLE_RATE as f32).sin() * 0.4)
		.collect()
}
fn collect(e: &mut Estimator, input: &[f32], chunk: usize) -> Vec<(u64, Mouth)> {
	let mut frames = Vec::new();
	for part in input.chunks(chunk) {
		e.push(part, |t, m| frames.push((t, m)));
	}
	frames
}
#[test]
fn clock_is_sample_based() {
	let s = tone(12 * HOP + 5);
	let whole = collect(&mut Estimator::default(), &s, s.len());
	assert_eq!(whole.len(), 10);
	for (i, (t, _)) in whole.iter().enumerate() {
		assert_eq!(*t, (240 + i * HOP) as u64);
	}
	for chunk in [1, 159, 160, 257, 512] {
		assert_eq!(whole, collect(&mut Estimator::default(), &s, chunk));
	}
}
#[test]
fn reset_discards_partial_window_and_history() {
	let mut e = Estimator::default();
	let s = tone(1329);
	let first = collect(&mut e, &s, 61);
	assert_eq!(e.reset(), Mouth::default());
	assert_eq!(first, collect(&mut e, &s, 333));
}
#[test]
fn silence_releases_after_speech() {
	let mut e = Estimator::default();
	let first = collect(&mut e, &[0.; 1600], 100);
	assert!(first.iter().all(|(_, m)| *m == Mouth::default()));
	let active = collect(&mut e, &tone(3200), 320);
	assert!(active.last().unwrap().1.vowels.iter().sum::<f32>() > 0.4);
	let end = collect(&mut e, &[0.; 3200], 128);
	assert!(end.iter().any(|(_, m)| m.closure > 0.));
	assert!(end[10..].iter().all(|(_, m)| *m == Mouth::default()));
}
#[test]
fn weights_are_finite_and_exclusive() {
	let s: Vec<_> = [f32::NAN, 1.1, -9., f32::INFINITY, 0., 0.002].repeat(1000);
	for (_, m) in collect(&mut Estimator::default(), &s, 97) {
		assert!(m.vowels.iter().all(|v| (0.0..=1.).contains(v)));
		assert!((0.0..=1.).contains(&(m.closure + m.vowels.iter().sum::<f32>())));
	}
}
