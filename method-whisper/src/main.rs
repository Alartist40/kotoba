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
#[command(name = "kotoba-whisper", about = "Method 2: Handy-style Decoupled Whisper ASR + LLM Translation")]
pub struct Config {
    #[arg(long, default_value = "../models/ggml-base.bin")]
    pub whisper_model: PathBuf,

    #[arg(long, default_value = "../bin/whisper-cli")]
    pub whisper_bin: String,

    #[arg(long, default_value = "../models/qwen2.5-1.5b-instruct-q4_k_m.gguf")]
    pub llm_model: PathBuf,

    #[arg(long, default_value = "/usr/share/cix/bin/llama-cli")]
    pub llama_bin: String,

    #[arg(short, long, value_enum, default_value_t = Direction::EnToJa)]
    pub direction: Direction,

    #[arg(long, default_value_t = 8766)]
    pub web_port: u16,

    #[arg(short, long, default_value_t = 4)]
    pub threads: u32,

    #[arg(long, default_value_t = false)]
    pub mock: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SubtitleEvent {
    pub chunk_id: u64,
    pub source_text: String,
    pub translated_text: String,
    pub latency_ms: u128,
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
    history: std::collections::VecDeque<(String, String)>,
    max_turns: usize,
}

impl RollingMemory {
    pub fn new(max_turns: usize) -> Self {
        Self {
            history: std::collections::VecDeque::new(),
            max_turns,
        }
    }

    pub fn add(&mut self, source: String, target: String) {
        if source.trim().is_empty() || target.trim().is_empty() {
            return;
        }
        self.history.push_back((source, target));
        while self.history.len() > self.max_turns {
            self.history.pop_front();
        }
    }

    pub fn format_prompt(&self, current_source: &str, direction: Direction) -> String {
        let (src_lang, tgt_lang) = match direction {
            Direction::EnToJa => ("English", "Japanese"),
            Direction::JaToEn => ("Japanese", "English"),
        };

        let mut prompt = format!(
            "<|im_start|>system\nYou are a professional live classroom interpreter. Translate the speech from {} to {}. Output ONLY the direct translation without explanations.\n",
            src_lang, tgt_lang
        );

        for (prev_src, prev_tgt) in &self.history {
            prompt.push_str(&format!("<|im_start|>user\n{}\n<|im_end|>\n<|im_start|>assistant\n{}\n<|im_end|>\n", prev_src, prev_tgt));
        }

        prompt.push_str(&format!("<|im_start|>user\n{}\n<|im_end|>\n<|im_start|>assistant\n", current_source));
        prompt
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
    println!("\x1b[1m\x1b[37m   KOTOBA: Method 2 (Handy-Style Whisper + LLM)         \x1b[0m");
    println!("\x1b[36m=========================================================\x1b[0m");
    println!(" Mode     : \x1b[1m\x1b[33m{:?}\x1b[0m", config.direction);
    println!(" ASR      : Whisper.cpp GGML (Base/Small)");
    println!(" LLM      : Local Contextual Translator");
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
            let mock_sentences = vec![
                "Good morning everyone, welcome to the university lecture.",
                "Today we are discussing real-time speech translation architectures.",
                "Offline edge AI enables translation even when camping without signal.",
                "Let us compare unified multimodal models with decoupled whisper systems.",
            ];

            for _sentence in mock_sentences {
                tokio::time::sleep(tokio::time::Duration::from_millis(900)).await;
                let mock_speech = vec![110u8; 16000 * 2 * 2];
                let _ = clause_tx.send(mock_speech).await;
            }
        } else {
            let mut child = Command::new("arecord")
                .arg("-q")
                .arg("-f").arg("S16_LE")
                .arg("-r").arg("16000")
                .arg("-c").arg("1")
                .arg("-t").arg("raw")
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

        let (source_text, translated_text) = if config.mock {
            tokio::time::sleep(tokio::time::Duration::from_millis(400)).await;
            let (src, tgt) = match config.direction {
                Direction::EnToJa => (
                    "Good morning, welcome to the lecture.".to_string(),
                    "皆さんおはようございます、講義へようこそ。".to_string(),
                ),
                Direction::JaToEn => (
                    "皆さんおはようございます、講義へようこそ。".to_string(),
                    "Good morning everyone, welcome to the lecture.".to_string(),
                ),
            };
            (src, tgt)
        } else {
            // Write temporary WAV for Whisper
            let temp_wav = std::env::temp_dir().join(format!("kotoba_whisper_{}.wav", chunk_id));
            tokio::fs::write(&temp_wav, &wav).await?;

            let whisper_lang = match config.direction {
                Direction::EnToJa => "en",
                Direction::JaToEn => "ja",
            };

            let whisper_bin = if Path::new(&config.whisper_bin).exists() {
                config.whisper_bin.clone()
            } else if Path::new("../bin/whisper-cli").exists() {
                "../bin/whisper-cli".to_string()
            } else {
                config.whisper_bin.clone()
            };

            // Run Whisper ASR
            let whisper_out = Command::new(&whisper_bin)
                .arg("-m").arg(&config.whisper_model)
                .arg("-f").arg(&temp_wav)
                .arg("-l").arg(whisper_lang)
                .arg("--no-timestamps")
                .arg("-t").arg(config.threads.to_string())
                .output()
                .await;

            let _ = tokio::fs::remove_file(&temp_wav).await;

            let recognized = match whisper_out {
                Ok(out) => String::from_utf8_lossy(&out.stdout).trim().to_string(),
                Err(e) => format!("[ASR error: {}]", e),
            };

            if recognized.is_empty() || recognized.starts_with('[') {
                ("[No speech]".to_string(), "[No speech detected]".to_string())
            } else {
                // Run Local LLM Translation with Context
                let prompt = memory.format_prompt(&recognized, config.direction);
                let llm_out = Command::new(&config.llama_bin)
                    .arg("-m").arg(&config.llm_model)
                    .arg("-p").arg(&prompt)
                    .arg("--temp").arg("0.1")
                    .arg("-n").arg("128")
                    .arg("-t").arg(config.threads.to_string())
                    .arg("--no-warmup")
                    .output()
                    .await;

                let trans = match llm_out {
                    Ok(out) => String::from_utf8_lossy(&out.stdout).trim().to_string(),
                    Err(e) => format!("[Translation error: {}]", e),
                };

                (recognized, trans)
            }
        };

        let latency_ms = start_time.elapsed().as_millis();
        println!("ASR: \"{}\" -> \x1b[32m\"{}\"\x1b[0m \x1b[90m({}ms)\x1b[0m", source_text, translated_text, latency_ms);

        memory.add(source_text.clone(), translated_text.clone());

        let _ = web_tx.send(SubtitleEvent {
            chunk_id,
            source_text,
            translated_text,
            latency_ms,
        });
    }

    Ok(())
}
