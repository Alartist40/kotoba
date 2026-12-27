mod vad;

use anyhow::Result;
use axum::{
    extract::State,
    response::{
        sse::{Event, KeepAlive, Sse},
        Html,
    },
    routing::get,
    Router,
};
use clap::{Parser, ValueEnum};
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Instant;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{broadcast, mpsc};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;
use tower_http::cors::CorsLayer;
use vad::DynamicVad;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Direction {
    #[value(name = "en-ja")]
    EnToJa,
    #[value(name = "ja-en")]
    JaToEn,
}

#[derive(Parser, Debug, Clone)]
#[command(name = "kotoba-lfm", about = "Method 1: Unified LFM3-Audio with Dynamic VAD")]
pub struct Config {
    #[arg(short, long, default_value = "../models/LFM3-Audio-2B-Q4_K_M.gguf")]
    pub model: PathBuf,

    #[arg(long, default_value = "../models/mmproj-LFM3-Audio-2B-Q8_0.gguf")]
    pub mmproj: PathBuf,

    #[arg(long, default_value = "../bin/llama-mtmd-cli")]
    pub llama_bin: String,

    #[arg(short, long, value_enum, default_value_t = Direction::EnToJa)]
    pub direction: Direction,

    #[arg(long, default_value_t = 8765)]
    pub web_port: u16,

    #[arg(short, long, default_value_t = 4)]
    pub threads: u32,

    #[arg(long, default_value_t = false)]
    pub mock: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SubtitleEvent {
    pub chunk_id: u64,
    pub text: String,
    pub latency_ms: u128,
    pub is_partial: bool,
}

pub fn create_wav(pcm_data: &[u8]) -> Vec<u8> {
    let sample_rate = 16000u32;
    let channels = 1u16;
    let bits_per_sample = 16u16;
    let byte_rate = sample_rate * channels as u32 * (bits_per_sample as u32 / 8);
    let block_align = channels * (bits_per_sample / 8);
    let subchunk2_size = pcm_data.len() as u32;
    let chunk_size = 36 + subchunk2_size;

    let mut wav = Vec::with_capacity(44 + pcm_data.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&chunk_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&channels.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&bits_per_sample.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&subchunk2_size.to_le_bytes());
    wav.extend_from_slice(pcm_data);
    wav
}

pub struct RollingMemory {
    sentences: std::collections::VecDeque<String>,
    max_sentences: usize,
}

impl RollingMemory {
    pub fn new(max_sentences: usize) -> Self {
        Self {
            sentences: std::collections::VecDeque::new(),
            max_sentences,
        }
    }

    pub fn add(&mut self, sentence: String) {
        if sentence.trim().is_empty() {
            return;
        }
        self.sentences.push_back(sentence);
        while self.sentences.len() > self.max_sentences {
            self.sentences.pop_front();
        }
    }

    pub fn get_context(&self) -> String {
        self.sentences.iter().cloned().collect::<Vec<_>>().join(" ")
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let config = Config::parse();
    let (web_tx, _) = broadcast::channel::<SubtitleEvent>(128);

    // Launch Web Subtitle Server
    let web_state = Arc::new(web_tx.clone());
    let app = Router::new()
        .route("/", get(|| async { Html(include_str!("../../src/web/index.html")) }))
        .route(
            "/events",
            get(|State(tx): State<Arc<broadcast::Sender<SubtitleEvent>>>| async move {
                let rx = tx.subscribe();
                let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
                    Ok(event) => {
                        let json = serde_json::to_string(&event).unwrap_or_default();
                        Some(Ok::<Event, Infallible>(Event::default().data(json)))
                    }
                    Err(_) => None,
                });
                Sse::new(stream).keep_alive(KeepAlive::default())
            }),
        )
        .layer(CorsLayer::permissive())
        .with_state(web_state);

    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{}", config.web_port)).await?;
    println!("\x1b[36m=========================================================\x1b[0m");
    println!("\x1b[1m\x1b[37m      KOTOBA: Method 1 (Unified LFM3-Audio + VAD)        \x1b[0m");
    println!("\x1b[36m=========================================================\x1b[0m");
    println!(" Mode     : \x1b[1m\x1b[33m{:?}\x1b[0m", config.direction);
    println!(" Engine   : LFM3-Audio-2B (GGUF)");
    println!(" VAD      : Dynamic Energy & Natural Pause Segmenter");
    println!(" Web URL  : \x1b[32mhttp://localhost:{}\x1b[0m", config.web_port);
    println!("\x1b[36m---------------------------------------------------------\x1b[0m\n");

    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let (clause_tx, mut clause_rx) = mpsc::channel::<Vec<u8>>(16);

    // Audio Ingestion with Dynamic VAD
    let is_mock = config.mock;
    tokio::spawn(async move {
        let mut vad = DynamicVad::new();
        if is_mock {
            // Simulated lecture phrases with realistic pauses
            for _i in 1..=6 {
                tokio::time::sleep(tokio::time::Duration::from_millis(800)).await;
                // Emit simulated ~2s speech buffer
                let mock_speech = vec![120u8; 16000 * 2 * 2];
                let _ = clause_tx.send(mock_speech).await;
            }
        } else {
            let mut child = Command::new("arecord")
                .arg("-q")
                .arg("-f")
                .arg("S16_LE")
                .arg("-r")
                .arg("16000")
                .arg("-c")
                .arg("1")
                .arg("-t")
                .arg("raw")
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("Failed to spawn arecord");

            let mut stdout = child.stdout.take().expect("Failed to open arecord stdout");
            let mut buf = [0u8; 1024];

            while let Ok(n) = stdout.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                if let Some(clause) = vad.process_samples(&buf[..n]) {
                    if clause_tx.send(clause).await.is_err() {
                        break;
                    }
                }
            }
        }
    });

    let mut chunk_id = 0u64;
    let mut memory = RollingMemory::new(3);

    while let Some(pcm_clause) = clause_rx.recv().await {
        chunk_id += 1;
        let start_time = Instant::now();
        let wav = create_wav(&pcm_clause);
        let duration_sec = (pcm_clause.len() as f32) / 32000.0;

        print!("\x1b[1m\x1b[34m[Clause #{:03} - {:.1}s]\x1b[0m ", chunk_id, duration_sec);

        let translated_text = if config.mock {
            tokio::time::sleep(tokio::time::Duration::from_millis(350)).await;
            match config.direction {
                Direction::EnToJa => "人工知能の講義へようこそ。リアルタイム翻訳をテストしています。".to_string(),
                Direction::JaToEn => "Welcome to the artificial intelligence lecture. We are testing real-time translation.".to_string(),
            }
        } else {
            // Write temporary WAV
            let temp_wav = std::env::temp_dir().join(format!("kotoba_lfm_{}.wav", chunk_id));
            tokio::fs::write(&temp_wav, &wav).await?;

            let context_prefix = memory.get_context();
            let sys_prompt = match config.direction {
                Direction::EnToJa => {
                    if context_prefix.is_empty() {
                        "Translate the following speech from English to Japanese in text form.".to_string()
                    } else {
                        format!("Previous translated sentences: '{}'. Translate the following speech from English to Japanese in text form.", context_prefix)
                    }
                }
                Direction::JaToEn => {
                    if context_prefix.is_empty() {
                        "Translate the following speech from Japanese to English in text form.".to_string()
                    } else {
                        format!("Previous translated sentences: '{}'. Translate the following speech from Japanese to English in text form.", context_prefix)
                    }
                }
            };

            let llama_bin = if Path::new(&config.llama_bin).exists() {
                config.llama_bin.clone()
            } else if Path::new("../bin/llama-mtmd-cli").exists() {
                "../bin/llama-mtmd-cli".to_string()
            } else {
                config.llama_bin.clone()
            };

            let output = Command::new(&llama_bin)
                .arg("-m").arg(&config.model)
                .arg("-mm").arg(&config.mmproj)
                .arg("--audio").arg(&temp_wav)
                .arg("-sys").arg(&sys_prompt)
                .arg("-p").arg("<__media__>")
                .arg("--temp").arg("0")
                .arg("-t").arg(config.threads.to_string())
                .arg("--no-warmup")
                .output()
                .await;

            let _ = tokio::fs::remove_file(&temp_wav).await;

            match output {
                Ok(out) => {
                    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if text.is_empty() {
                        "[No speech detected]".to_string()
                    } else {
                        text
                    }
                }
                Err(e) => format!("[Inference error: {}]", e),
            }
        };

        let latency_ms = start_time.elapsed().as_millis();
        println!("\x1b[32m{}\x1b[0m \x1b[90m({}ms)\x1b[0m", translated_text, latency_ms);

        memory.add(translated_text.clone());

        let _ = web_tx.send(SubtitleEvent {
            chunk_id,
            text: translated_text,
            latency_ms,
            is_partial: false,
        });
    }

    Ok(())
}
