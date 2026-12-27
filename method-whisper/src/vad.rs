/// Pure-Rust Dynamic Voice Activity Detector (VAD) & Natural Pause Segmenter
/// Deconstructed from Handy's audio_toolkit principles for zero-bloat embedded execution.

#[allow(dead_code)]
pub const SAMPLE_RATE: u32 = 16000;
pub const FRAME_SIZE: usize = 512; // 32ms at 16kHz

pub struct DynamicVad {
    energy_threshold: f32,
    speech_frames_threshold: usize,
    silence_frames_threshold: usize,
    min_speech_samples: usize,
    max_speech_samples: usize,

    // State
    in_speech: bool,
    consecutive_speech: usize,
    consecutive_silence: usize,
    accumulated_pcm: Vec<u8>,
    preroll_buffer: Vec<u8>,
}

impl DynamicVad {
    pub fn new() -> Self {
        Self {
            energy_threshold: 0.015,             // RMS threshold for speech
            speech_frames_threshold: 3,         // ~96ms of speech to trigger onset
            silence_frames_threshold: 12,       // ~384ms of silence to trigger natural breath pause
            min_speech_samples: 16000 * 3 / 2,  // 1.5s min speech
            max_speech_samples: 16000 * 8,      // 8.0s max chunk ceiling
            in_speech: false,
            consecutive_speech: 0,
            consecutive_silence: 0,
            accumulated_pcm: Vec::with_capacity(16000 * 4 * 2),
            preroll_buffer: Vec::with_capacity(512 * 6 * 2), // ~200ms pre-roll
        }
    }

    /// Computes Normalized RMS energy of a 16-bit PCM frame.
    pub fn compute_rms(frame_bytes: &[u8]) -> f32 {
        if frame_bytes.is_empty() {
            return 0.0;
        }
        let mut sum_sq = 0.0f64;
        let sample_count = frame_bytes.len() / 2;
        for chunk in frame_bytes.chunks_exact(2) {
            let sample = i16::from_le_bytes([chunk[0], chunk[1]]) as f64 / 32768.0;
            sum_sq += sample * sample;
        }
        (sum_sq / (sample_count as f64)).sqrt() as f32
    }

    /// Feeds incoming raw PCM bytes. Returns Some(chunk_bytes) when a natural clause boundary is detected.
    pub fn process_samples(&mut self, pcm_data: &[u8]) -> Option<Vec<u8>> {
        let frame_byte_size = FRAME_SIZE * 2; // 16-bit = 2 bytes per sample
        let mut result = None;

        for frame in pcm_data.chunks(frame_byte_size) {
            if frame.len() < frame_byte_size {
                continue;
            }

            let rms = Self::compute_rms(frame);
            let is_voice = rms >= self.energy_threshold;

            if !self.in_speech {
                // Buffer pre-roll to catch initial consonant onset
                self.preroll_buffer.extend_from_slice(frame);
                if self.preroll_buffer.len() > frame_byte_size * 6 {
                    self.preroll_buffer.drain(0..frame_byte_size);
                }

                if is_voice {
                    self.consecutive_speech += 1;
                    if self.consecutive_speech >= self.speech_frames_threshold {
                        self.in_speech = true;
                        self.consecutive_speech = 0;
                        self.consecutive_silence = 0;
                        self.accumulated_pcm.clear();
                        self.accumulated_pcm.extend_from_slice(&self.preroll_buffer);
                    }
                } else {
                    self.consecutive_speech = 0;
                }
            } else {
                // Currently in speech
                self.accumulated_pcm.extend_from_slice(frame);
                let current_samples = self.accumulated_pcm.len() / 2;

                if !is_voice {
                    self.consecutive_silence += 1;
                } else {
                    self.consecutive_silence = 0;
                }

                // Cut condition 1: Natural breath pause after minimum duration
                let natural_pause = self.consecutive_silence >= self.silence_frames_threshold
                    && current_samples >= self.min_speech_samples;

                // Cut condition 2: Max duration ceiling reached
                let max_ceiling = current_samples >= self.max_speech_samples;

                if natural_pause || max_ceiling {
                    let emitted = std::mem::take(&mut self.accumulated_pcm);
                    self.in_speech = false;
                    self.consecutive_silence = 0;
                    self.consecutive_speech = 0;
                    self.preroll_buffer.clear();
                    result = Some(emitted);
                    break;
                }
            }
        }

        result
    }

    /// Flushes any remaining speech in the buffer.
    #[allow(dead_code)]
    pub fn flush(&mut self) -> Option<Vec<u8>> {
        if self.in_speech && self.accumulated_pcm.len() >= self.min_speech_samples * 2 {
            self.in_speech = false;
            Some(std::mem::take(&mut self.accumulated_pcm))
        } else {
            None
        }
    }
}
