//! Sound output of the desktop window: one thread mixes all playing sounds into the default
//! device.
//!
//! The device is open only while something plays. Each [`Voice`] knows which of its frames a
//! person hears now, so a page can keep its pictures on the sound.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use voxr::realtime::{AudioOutConfig, AudioOutSink};

/// Sample rate of all voices in Hz.
pub(crate) const RATE: u32 = 48_000;
const CHANNELS: usize = 2;
/// Frames mixed at once: 10 ms.
const CHUNK_FRAMES: usize = 480;
/// Frames that the device holds. A sink without a delay of its own counts with them.
const DEVICE_FRAMES: usize = 3072;
/// Time without voices after which the device closes.
const IDLE_CLOSE: Duration = Duration::from_secs(5);
/// Time before a device that did not open gets another try.
const RETRY_AFTER: Duration = Duration::from_secs(10);
/// A write that takes this long waited for a full device.
const BLOCKED_WRITE: Duration = Duration::from_millis(2);
/// Sound that a sink can take beyond a full device.
const MAX_AHEAD: Duration = Duration::from_millis(500);
/// Gain change per frame. A change from silence to full volume takes 10 ms, without a click.
const GAIN_STEP: f32 = 1.0 / CHUNK_FRAMES as f32;

type OpenSink = dyn Fn(AudioOutConfig) -> Result<Box<dyn AudioOutSink>, String> + Send + Sync;

/// The sound device, shared by all tabs.
#[derive(Clone)]
pub(crate) struct SoundOutput {
    shared: Arc<Shared>,
}

struct Shared {
    open: Box<OpenSink>,
    mix: Mutex<Mix>,
    changed: Condvar,
}

#[derive(Default)]
struct Mix {
    voices: HashMap<u64, VoiceState>,
    next_id: u64,
    thread_runs: bool,
    /// Time of the last error of the device.
    broken_at: Option<Instant>,
}

#[derive(Default)]
struct VoiceState {
    /// Interleaved stereo samples that wait for the device.
    samples: VecDeque<i16>,
    gain: f32,
    target: f32,
    /// No samples follow those in the queue.
    complete: bool,
    /// The owner is gone. The voice fades and goes.
    dropped: bool,
    /// The clock of the page runs since then, so frames for the time until now are skipped.
    late_since: Option<Instant>,
    /// Frames still to skip.
    skip: usize,
    /// Frames given to the device or skipped.
    played: u64,
    /// Time at which a person hears frame `played`.
    heard_at: Option<Instant>,
}

/// What a voice does now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VoiceStatus {
    /// The device does not play.
    Broken,
    /// A person heard everything.
    Over,
    /// The first frames did not reach the ear yet, or the voice plays.
    Playing {
        /// Frames that a person heard, or `None` before the first one.
        heard: Option<u64>,
        /// Frames in the queue.
        queued: usize,
    },
}

/// One sound in the mix. Dropping it fades the sound out.
pub(crate) struct Voice {
    shared: Arc<Shared>,
    id: u64,
}

fn locked(shared: &Shared) -> MutexGuard<'_, Mix> {
    shared.mix.lock().unwrap_or_else(PoisonError::into_inner)
}

fn frames_in(time: Duration) -> usize {
    (time.as_secs_f64() * f64::from(RATE)).round() as usize
}

fn time_of(frames: usize) -> Duration {
    Duration::from_secs_f64(frames as f64 / f64::from(RATE))
}

#[cfg(target_os = "linux")]
fn open_default(config: AudioOutConfig) -> Result<Box<dyn AudioOutSink>, String> {
    voxr::realtime::AlsaSink::open_default(config)
        .map(|sink| Box::new(sink) as Box<dyn AudioOutSink>)
        .map_err(|err| err.to_string())
}

#[cfg(not(target_os = "linux"))]
fn open_default(_config: AudioOutConfig) -> Result<Box<dyn AudioOutSink>, String> {
    Err("no sound output on this system".to_owned())
}

impl SoundOutput {
    /// The default device of the system.
    pub(crate) fn system() -> Self {
        Self::with_sinks(open_default)
    }

    pub(crate) fn with_sinks(
        open: impl Fn(AudioOutConfig) -> Result<Box<dyn AudioOutSink>, String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                open: Box::new(open),
                mix: Mutex::new(Mix::default()),
                changed: Condvar::new(),
            }),
        }
    }

    /// Add a voice with `volume` from 0 to 1.
    ///
    /// With `late_since`, the voice joins a clock that runs since then, and skips what the
    /// clock already passed.
    pub(crate) fn voice(&self, volume: f32, late_since: Option<Instant>) -> Voice {
        let mut mix = locked(&self.shared);
        let id = mix.next_id;
        mix.next_id += 1;
        mix.voices.insert(
            id,
            VoiceState {
                gain: volume,
                target: volume,
                late_since,
                ..VoiceState::default()
            },
        );
        let rests = mix
            .broken_at
            .is_some_and(|broken_at| broken_at.elapsed() < RETRY_AFTER);
        if !mix.thread_runs && !rests {
            let shared = Arc::clone(&self.shared);
            let started = std::thread::Builder::new()
                .name("sound-out".to_owned())
                .spawn(move || run_device(&shared));
            mix.broken_at = started.is_err().then(Instant::now);
            mix.thread_runs = started.is_ok();
        }
        drop(mix);
        self.shared.changed.notify_all();
        Voice {
            shared: Arc::clone(&self.shared),
            id,
        }
    }
}

impl Voice {
    fn with<T>(&self, f: impl FnOnce(&mut VoiceState) -> T) -> Option<T> {
        locked(&self.shared).voices.get_mut(&self.id).map(f)
    }

    /// Add interleaved stereo samples at [`RATE`].
    pub(crate) fn push(&self, samples: &[i16]) {
        self.with(|voice| voice.samples.extend(samples));
        self.shared.changed.notify_all();
    }

    /// No samples follow.
    pub(crate) fn complete(&self) {
        self.with(|voice| voice.complete = true);
    }

    pub(crate) fn set_volume(&self, volume: f32) {
        self.with(|voice| voice.target = volume);
    }

    pub(crate) fn status(&self) -> VoiceStatus {
        let mix = locked(&self.shared);
        let Some(voice) = mix.voices.get(&self.id).filter(|_| mix.thread_runs) else {
            return VoiceStatus::Broken;
        };
        let queued = voice.samples.len() / CHANNELS;
        let heard = voice.heard_at.map(|heard_at| {
            let ahead = frames_in(heard_at.saturating_duration_since(Instant::now()));
            (voice.played, ahead as u64)
        });
        match heard {
            Some((_, 0)) if voice.complete && queued == 0 => VoiceStatus::Over,
            None if voice.complete && queued == 0 => VoiceStatus::Over,
            _ => VoiceStatus::Playing {
                heard: heard.and_then(|(played, ahead)| played.checked_sub(ahead)),
                queued,
            },
        }
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        let mut mix = locked(&self.shared);
        if !mix.thread_runs {
            mix.voices.remove(&self.id);
        } else if let Some(voice) = mix.voices.get_mut(&self.id) {
            voice.target = 0.0;
            voice.dropped = true;
        }
    }
}

/// Open the device and mix until nothing played for [`IDLE_CLOSE`].
fn run_device(shared: &Shared) {
    let config = AudioOutConfig {
        sample_rate: RATE,
        channels: CHANNELS as u16,
        buffer_frames: DEVICE_FRAMES,
    };
    let result = (shared.open)(config).and_then(|sink| play(shared, sink));
    if let Err(message) = result {
        eprintln!("axp-browser: no sound output: {message}");
        let mut mix = locked(shared);
        mix.thread_runs = false;
        mix.broken_at = Some(Instant::now());
        mix.voices.retain(|_, voice| !voice.dropped);
    }
}

fn play(shared: &Shared, mut sink: Box<dyn AudioOutSink>) -> Result<(), String> {
    let mut chunk = vec![0f32; CHUNK_FRAMES * CHANNELS];
    // Frames in the device, as of `written_at`.
    let mut held = 0usize;
    let mut written_at = Instant::now();
    // The device starts only when it is full, so silence follows the last sound.
    let mut flush = 0usize;
    loop {
        {
            let mut mix = locked(shared);
            while mix.voices.is_empty() && flush == 0 {
                let (next, wait) = shared
                    .changed
                    .wait_timeout(mix, IDLE_CLOSE)
                    .unwrap_or_else(PoisonError::into_inner);
                mix = next;
                if wait.timed_out() && mix.voices.is_empty() {
                    mix.thread_runs = false;
                    return Ok(());
                }
            }
            flush = if mix.voices.is_empty() {
                flush.saturating_sub(CHUNK_FRAMES)
            } else {
                DEVICE_FRAMES
            };
            held = held.saturating_sub(frames_in(written_at.elapsed()));
            written_at = Instant::now();
            chunk.fill(0.0);
            let heard_from = written_at + time_of(held);
            mix.voices
                .retain(|_, voice| voice.mix_into(&mut chunk, heard_from));
        }
        for sample in &mut chunk {
            *sample = sample.clamp(-1.0, 1.0);
        }
        let before = Instant::now();
        sink.write_interleaved_f32(&chunk)
            .map_err(|err| err.to_string())?;
        held = held.saturating_sub(frames_in(written_at.elapsed())) + CHUNK_FRAMES;
        written_at = Instant::now();
        if let Some(delay) = sink.delay_frames() {
            held = delay;
        } else if before.elapsed() >= BLOCKED_WRITE {
            held = DEVICE_FRAMES;
        }
        // A sink that never waits gets half a second more than a device holds, and no more.
        let waited = before.elapsed() >= BLOCKED_WRITE;
        let extra = held.checked_sub(DEVICE_FRAMES + frames_in(MAX_AHEAD));
        if let Some(extra) = extra.filter(|_| !waited) {
            std::thread::sleep(time_of(extra).min(MAX_AHEAD));
        }
    }
}

impl VoiceState {
    /// Add the next frames to `chunk`. A person hears its first frame at `heard_from`. Return
    /// `false` when the voice is over and its owner is gone.
    fn mix_into(&mut self, chunk: &mut [f32], heard_from: Instant) -> bool {
        if !self.samples.is_empty()
            && let Some(since) = self.late_since.take()
        {
            self.skip = frames_in(heard_from.saturating_duration_since(since));
        }
        let skip = self.skip.min(self.samples.len() / CHANNELS);
        self.samples.drain(..skip * CHANNELS);
        self.skip -= skip;
        self.played += skip as u64;
        let mut frames = 0;
        for frame in chunk.as_chunks_mut::<CHANNELS>().0 {
            let (Some(left), Some(right)) = (self.samples.pop_front(), self.samples.pop_front())
            else {
                break;
            };
            self.gain += (self.target - self.gain).clamp(-GAIN_STEP, GAIN_STEP);
            for (out, sample) in frame.iter_mut().zip([left, right]) {
                *out += f32::from(sample) / 32_768.0 * self.gain;
            }
            frames += 1;
        }
        if frames > 0 {
            self.played += frames as u64;
            self.heard_at = Some(heard_from + time_of(frames));
        }
        !self.dropped || (self.gain > 0.0 && frames > 0)
    }
}

#[cfg(test)]
pub(crate) mod test_device {
    use voxr::realtime::AudioOutBackendKind;

    use super::*;

    /// Everything that a device played, as interleaved samples.
    pub(crate) type Recording = Arc<Mutex<Vec<f32>>>;

    /// Device that plays in real time and holds [`DEVICE_FRAMES`].
    struct TestDevice {
        recording: Recording,
        started: Option<Instant>,
        written: usize,
    }

    impl AudioOutSink for TestDevice {
        fn write_interleaved_f32(&mut self, samples: &[f32]) -> voxr::Result<usize> {
            let started = *self.started.get_or_insert_with(Instant::now);
            // An empty device waits, so its time does not run ahead of the writes.
            self.written = self.written.max(frames_in(started.elapsed()));
            self.written += samples.len() / CHANNELS;
            let space_at = started + time_of(self.written.saturating_sub(DEVICE_FRAMES));
            std::thread::sleep(space_at.saturating_duration_since(Instant::now()));
            let mut recording = self.recording.lock().expect("recording");
            recording.extend_from_slice(samples);
            Ok(samples.len() / CHANNELS)
        }

        fn backend_kind(&self) -> AudioOutBackendKind {
            AudioOutBackendKind::Memory
        }

        fn sample_rate(&self) -> u32 {
            RATE
        }

        fn channels(&self) -> u16 {
            CHANNELS as u16
        }
    }

    pub(crate) fn output() -> (SoundOutput, Recording) {
        let recording = Recording::default();
        let shared = Arc::clone(&recording);
        let output = SoundOutput::with_sinks(move |_| {
            Ok(Box::new(TestDevice {
                recording: Arc::clone(&shared),
                started: None,
                written: 0,
            }))
        });
        (output, recording)
    }
}

#[cfg(test)]
mod tests {
    use super::test_device::{Recording, output};
    use super::*;

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(10), "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn left_of(recording: &Recording) -> Vec<f32> {
        recording
            .lock()
            .expect("recording")
            .iter()
            .copied()
            .step_by(2)
            .collect()
    }

    #[test]
    fn voices_mix_and_end() {
        let (output, recording) = output();
        let one = output.voice(1.0, None);
        let two = output.voice(0.5, None);
        assert!(matches!(
            one.status(),
            VoiceStatus::Playing { heard: None, .. }
        ));
        // One lock for both, so the device cannot play the first one alone.
        let mut mix = locked(&output.shared);
        for voice in [&one, &two] {
            let state = mix.voices.get_mut(&voice.id).expect("voice");
            state.samples.extend(vec![8_192; RATE as usize / 5 * 2]);
            state.complete = true;
        }
        drop(mix);
        wait_until("both end", || {
            one.status() == VoiceStatus::Over && two.status() == VoiceStatus::Over
        });
        let left = left_of(&recording);
        let loud = left.iter().filter(|s| (**s - 0.375).abs() < 1e-3).count();
        assert_eq!(loud, RATE as usize / 5);
        let total: f32 = left.iter().sum();
        assert!((total - 0.375 * 9_600.0).abs() < 1.0, "{total}");
    }

    #[test]
    fn a_dropped_voice_fades_and_a_volume_change_has_no_step() {
        let (output, recording) = output();
        let voice = output.voice(1.0, None);
        voice.push(&vec![16_384; RATE as usize * 4]);
        wait_until("it plays", || left_of(&recording).len() > 2_000);
        voice.set_volume(0.5);
        wait_until("it is quieter", || {
            left_of(&recording).iter().any(|s| (s - 0.25).abs() < 1e-3)
        });
        drop(voice);
        wait_until("it is silent", || left_of(&recording).last() == Some(&0.0));
        let left = left_of(&recording);
        let step = left
            .windows(2)
            .skip_while(|pair| pair[0] == 0.0)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max);
        assert!(step < 0.002, "{step}");
    }

    #[test]
    fn a_late_voice_skips_what_the_clock_passed() {
        let (output, _recording) = output();
        let since = Instant::now()
            .checked_sub(Duration::from_millis(300))
            .expect("past");
        let voice = output.voice(1.0, Some(since));
        // Longer than the 300 ms that are over and the delay of the output.
        voice.push(&vec![100; RATE as usize * 4]);
        let mut heard = 0;
        wait_until("it is heard", || match voice.status() {
            VoiceStatus::Playing {
                heard: Some(frames),
                ..
            } => {
                heard = frames;
                frames > 0
            }
            _ => false,
        });
        let clock = frames_in(since.elapsed()) as u64;
        assert!(
            heard.abs_diff(clock) < 1_000,
            "{heard} heard, clock at {clock}"
        );
    }

    #[test]
    fn a_missing_device_breaks_the_voices_without_a_retry_at_once() {
        let opened = Arc::new(Mutex::new(0));
        let count = Arc::clone(&opened);
        let output = SoundOutput::with_sinks(move |_| {
            *count.lock().unwrap_or_else(PoisonError::into_inner) += 1;
            Err("no device".to_owned())
        });
        let first = output.voice(1.0, None);
        wait_until("it breaks", || first.status() == VoiceStatus::Broken);
        let second = output.voice(1.0, None);
        assert_eq!(second.status(), VoiceStatus::Broken);
        assert_eq!(*opened.lock().unwrap_or_else(PoisonError::into_inner), 1);
        drop((first, second));
        assert!(locked(&output.shared).voices.is_empty());
    }
}
