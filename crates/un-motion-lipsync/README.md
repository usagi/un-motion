# un-motion-lipsync

Experimental Japanese speech-to-mouth estimator. No microphone, playback, model
data, network or avatar transport is needed by the crate. No default app routing.

Use one `Estimator::default()` per voice. Feed normalized mono 16 kHz f32 samples
to `push` in order. Frames are centred at sample 240 + 160n and available at
480 + 160n. For precomputed audio, schedule by centre sample relative to the
playback cursor. Live consumers must account for 15 ms of analysis latency.
On stop, seek, discontinuity or EOF send the neutral value returned by `reset`.
A partial final window is discarded. To retain a short tail, feed silence before reset.

`Mouth.vowels` is ordered A, I, U, E, O. Its sum is the speech intensity.
Drive one set of mouth shapes, without adding a second jaw signal. Map to the
avatar in the consumer. Non-finite input is replaced with silence, finite input
clamped to [-1,1]. No heap allocation is required in the analysis loop.

## Calibration and scope

The two reference sets use sustained Japanese あー, いー, うー, えー, おー
from Windows OneCore Haruka and Ichiro at normal rate, resampled to 16 kHz.
For each 30 ms Hann window with RMS above 35% of the utterance maximum,
measure mean squared FFT magnitude per band, convert to dB relative to the
strongest band and floor at -50 dB. Round the median per band to whole dB.
The distance correction for front vowels and nasal heuristics are empirical.
Development included Ayumi and Sayaka. Rate variations of these voices are
regression probes, not independent evidence of human-speaker accuracy.

Audio alone narrows the last vowel during brief gaps and nasal transitions.
`closure` is a partial blend (at most 0.36), not a phoneme classification.
For long gaps the speech layer goes neutral. This sacrifices some /p/ and /m/
contacts to reduce spurious closures on /k/ and /n/.

For synthesized Japanese speech, build one `LipTrack::from_japanese` from
the matching synthesis result. Include pauses, use exclusive end samples
after speed adjustment and resampling, and count any final question rise.
The adapter must verify correspondence to this utterance. Length validation
alone cannot catch a different utterance of equal duration. If unavailable
or rejected, retain audio-only estimates. Never stretch text uniformly.
Call `track.apply(cursor, mouth)` at the PCM playback position. It replaces
the acoustic closure cue and fades the vowels around /p/, /b/, /m/ and
their palatalized variants, including an immediately preceding /cl/.
Discard the track at stop or replacement. Mixed audio, room noise,
overlapping speakers and non-Japanese speech are unvalidated.

## Coexistence with tracked expressions

Keep one `MouthMixer<N>` per avatar and choose a fixed ordering for the
tracked articulation channels (e.g. jaw open, mouth close and pucker).
Route smile, gaze, brows and blink independently. Only call `observe` with a
new valid lower-face sample. A tracked zero suppresses speech. Eye-only frames,
cached values, repeated packets and tracking loss must not refresh this clock.
Use a shared monotonic timebase for packet capture and output. Call
`observe_audio` even while tracking is active so fallback uses current speech.
Sample every output tick and send zeros too, including when both sources stop.

For a valid pose already resampled to the current output tick, use
`observe_tracking_frame(now, previous_tick, pose)` instead of `observe`.
Pass the immediately preceding output time (including ticks with no new
pose), or `None` on startup/reset. This avoids an additional fade-out step
on reacquisition. Never use it to re-stamp remote or buffered duplicates.

Hold tracking for 100 ms and audio for 60 ms after the last sample. A 100 ms
fade releases each source. On recovery during a fade, blend the previous
pose into the new one. Use `stop_audio(now)` for explicit playback cancellation
or EOF, and `reset()` on session changes after discarding queued inputs.

Map the two outputs once. When JawOpen and A resolve to the same physical
shape use `merged_a(jaw_index)` for that shape. Otherwise preserve the native
jaw and the separate vowels. Do not independently send the original inputs
to the same avatar. The mixer assumes that bindings and tracking validity
are known by the caller. It does not infer them from the model name.

Run `cargo test --locked --offline -p un-motion-lipsync` from the UNM workspace.

## Microphone input

Use a fresh `MicrophoneEstimator` per continuous input. Feed 160 mono samples
at 16 kHz per hop, marking only inactive audio as background. Include the
release tail in the active interval. The caller owns activity detection and
output gating. Background power is estimated per band after seven stable
inactive windows. Voiced frames never update this estimate. The microphone
path also checks for transient nasal resonances in the second low band.
Use `Estimator::push` as before for prerecorded speech and synthesized audio.
