use anyhow::{Context, Result};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::mpsc;

pub const DEFAULT_SAMPLE_RATE: u32 = 16000;
pub const DEFAULT_CHANNELS: u16 = 1;
pub const DEFAULT_BITS_PER_SAMPLE: u16 = 16;

#[derive(Debug, Clone)]
pub struct AudioChunk {
    pub id: u64,
    pub timestamp_ms: u64,
    pub duration_sec: f32,
    pub pcm_bytes: Vec<u8>,
    pub wav_bytes: Vec<u8>,
}

/// Creates a standard 44-byte RIFF/WAVE header for linear PCM audio.
pub fn create_wav(pcm_data: &[u8], sample_rate: u32, channels: u16, bits_per_sample: u16) -> Vec<u8> {
    let byte_rate = sample_rate * channels as u32 * (bits_per_sample as u32 / 8);
    let block_align = channels * (bits_per_sample / 8);
    let subchunk2_size = pcm_data.len() as u32;
    let chunk_size = 36 + subchunk2_size;

    let mut wav = Vec::with_capacity(44 + pcm_data.len());
    // RIFF Chunk
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&chunk_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");

    // "fmt " sub-chunk
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // Subchunk1Size for PCM
    wav.extend_from_slice(&1u16.to_le_bytes());  // AudioFormat 1 = PCM
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&bits_per_sample.to_le_bytes());

    // "data" sub-chunk
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&subchunk2_size.to_le_bytes());
    wav.extend_from_slice(pcm_data);

    wav
}

/// Spawns arecord or mock generator to capture audio in continuous chunks.
pub struct AudioStreamer {
    stop_signal: Arc<AtomicBool>,
}

impl AudioStreamer {
    pub fn new() -> Self {
        Self {
            stop_signal: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn stop(&self) {
        self.stop_signal.store(true, Ordering::SeqCst);
    }

    /// Spawns live mic capture via arecord (16kHz 16-bit mono PCM).
    pub fn start_mic(
        &self,
        chunk_sec: f32,
        tx: mpsc::Sender<AudioChunk>,
    ) -> tokio::task::JoinHandle<Result<()>> {
        let stop = self.stop_signal.clone();
        tokio::spawn(async move {
            let bytes_per_sec = DEFAULT_SAMPLE_RATE * (DEFAULT_BITS_PER_SAMPLE as u32 / 8) * (DEFAULT_CHANNELS as u32);
            let chunk_size = ((bytes_per_sec as f32) * chunk_sec) as usize;

            // arecord -f S16_LE -r 16000 -c 1 -t raw
            let mut child = Command::new("arecord")
                .arg("-q")
                .arg("-f")
                .arg("S16_LE")
                .arg("-r")
                .arg(DEFAULT_SAMPLE_RATE.to_string())
                .arg("-c")
                .arg(DEFAULT_CHANNELS.to_string())
                .arg("-t")
                .arg("raw")
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .context("Failed to spawn arecord for audio capture. Is ALSA installed?")?;

            let mut stdout = child.stdout.take().context("No stdout from arecord")?;
            let mut chunk_id = 0u64;

            while !stop.load(Ordering::SeqCst) {
                let mut buffer = vec![0u8; chunk_size];
                let mut read_bytes = 0;

                while read_bytes < chunk_size {
                    match stdout.read(&mut buffer[read_bytes..]).await {
                        Ok(0) => break, // EOF
                        Ok(n) => read_bytes += n,
                        Err(e) => {
                            eprintln!("Error reading audio stream: {}", e);
                            break;
                        }
                    }
                }

                if read_bytes == 0 {
                    break;
                }

                buffer.truncate(read_bytes);
                let wav_bytes = create_wav(
                    &buffer,
                    DEFAULT_SAMPLE_RATE,
                    DEFAULT_CHANNELS,
                    DEFAULT_BITS_PER_SAMPLE,
                );

                chunk_id += 1;
                let chunk = AudioChunk {
                    id: chunk_id,
                    timestamp_ms: chunk_id * (chunk_sec * 1000.0) as u64,
                    duration_sec: chunk_sec,
                    pcm_bytes: buffer,
                    wav_bytes,
                };

                if tx.send(chunk).await.is_err() {
                    break;
                }
            }

            let _ = child.kill().await;
            Ok(())
        })
    }

    /// Generates simulated audio chunks for testing and dry-run development.
    pub fn start_mock(
        &self,
        chunk_sec: f32,
        total_chunks: usize,
        tx: mpsc::Sender<AudioChunk>,
    ) -> tokio::task::JoinHandle<Result<()>> {
        let stop = self.stop_signal.clone();
        tokio::spawn(async move {
            let bytes_per_sec = DEFAULT_SAMPLE_RATE * (DEFAULT_BITS_PER_SAMPLE as u32 / 8) * (DEFAULT_CHANNELS as u32);
            let chunk_size = ((bytes_per_sec as f32) * chunk_sec) as usize;

            for chunk_id in 1..=total_chunks {
                if stop.load(Ordering::SeqCst) {
                    break;
                }

                // Generate a gentle sine wave tone for mock audio
                let mut buffer = Vec::with_capacity(chunk_size);
                for i in 0..(chunk_size / 2) {
                    let sample = (3000.0 * (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / (DEFAULT_SAMPLE_RATE as f32)).sin()) as i16;
                    buffer.extend_from_slice(&sample.to_le_bytes());
                }

                let wav_bytes = create_wav(
                    &buffer,
                    DEFAULT_SAMPLE_RATE,
                    DEFAULT_CHANNELS,
                    DEFAULT_BITS_PER_SAMPLE,
                );

                let chunk = AudioChunk {
                    id: chunk_id as u64,
                    timestamp_ms: (chunk_id as f32 * chunk_sec * 1000.0) as u64,
                    duration_sec: chunk_sec,
                    pcm_bytes: buffer,
                    wav_bytes,
                };

                if tx.send(chunk).await.is_err() {
                    break;
                }

                tokio::time::sleep(tokio::time::Duration::from_millis((chunk_sec * 1000.0) as u64)).await;
            }
            Ok(())
        })
    }
}
