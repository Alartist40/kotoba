use crate::config::{Config, Direction};
use anyhow::{Context, Result};
use std::path::Path;
use std::process::Stdio;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TranslationToken {
    pub chunk_id: u64,
    pub token: String,
    pub is_final: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TranslationResult {
    pub chunk_id: u64,
    pub direction: String,
    pub translated_text: String,
    pub latency_ms: u128,
}

pub struct LfmEngine {
    config: Config,
}

impl LfmEngine {
    pub fn new(config: Config) -> Self {
        Self { config }
    }

    /// Builds the system prompt for the desired task.
    pub fn get_system_prompt(direction: Direction) -> &'static str {
        match direction {
            Direction::EnToJa => "Translate the following speech from English to Japanese in text form.",
            Direction::JaToEn => "Translate the following speech from Japanese to English in text form.",
            Direction::AsrOnly => "Perform ASR.",
        }
    }

    /// Formats command-line arguments for llama-mtmd-cli.
    pub fn format_cli_args(
        model_path: &Path,
        mmproj_path: &Path,
        audio_path: &Path,
        direction: Direction,
        threads: u32,
    ) -> Vec<String> {
        vec![
            "-m".to_string(),
            model_path.to_string_lossy().to_string(),
            "-mm".to_string(),
            mmproj_path.to_string_lossy().to_string(),
            "--audio".to_string(),
            audio_path.to_string_lossy().to_string(),
            "-sys".to_string(),
            Self::get_system_prompt(direction).to_string(),
            "-p".to_string(),
            "<__media__>".to_string(),
            "--temp".to_string(),
            "0".to_string(),
            "-t".to_string(),
            threads.to_string(),
            "--no-warmup".to_string(),
        ]
    }

    /// Executes inference on a WAV chunk, streaming partial tokens as they appear.
    pub async fn infer_chunk(
        &self,
        chunk_id: u64,
        wav_bytes: &[u8],
        token_tx: Option<mpsc::Sender<TranslationToken>>,
    ) -> Result<TranslationResult> {
        let start_time = Instant::now();

        if self.config.mock {
            return self.infer_mock(chunk_id, token_tx).await;
        }

        // Write WAV bytes to temporary file for llama-mtmd-cli
        let temp_dir = std::env::temp_dir();
        let temp_wav = temp_dir.join(format!("kotoba_chunk_{}_{}.wav", chunk_id, std::process::id()));
        tokio::fs::write(&temp_wav, wav_bytes)
            .await
            .context("Failed to write temporary WAV chunk")?;

        let args = Self::format_cli_args(
            &self.config.model,
            &self.config.mmproj,
            &temp_wav,
            self.config.direction,
            self.config.threads,
        );

        let binary_to_run = if Path::new(&self.config.llama_bin).exists() {
            Path::new(&self.config.llama_bin).to_path_buf()
        } else if Path::new("bin").join(&self.config.llama_bin).exists() {
            Path::new("bin").join(&self.config.llama_bin)
        } else {
            Path::new(&self.config.llama_bin).to_path_buf()
        };

        let mut child = Command::new(&binary_to_run)
            .args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("Failed to spawn {}. Please verify the binary exists in PATH or kotoba/bin/.", binary_to_run.display()))?;

        let stdout = child.stdout.take().context("No stdout from llama-mtmd-cli")?;
        let mut reader = BufReader::new(stdout).lines();

        let mut full_output = String::new();

        while let Ok(Some(line)) = reader.next_line().await {
            // Filter out system info or model load logs
            if line.starts_with("system_info:") || line.starts_with("llama_") {
                continue;
            }

            full_output.push_str(&line);
            full_output.push(' ');

            if let Some(ref tx) = token_tx {
                let _ = tx.send(TranslationToken {
                    chunk_id,
                    token: line,
                    is_final: false,
                }).await;
            }
        }

        let _ = child.wait().await;
        let _ = tokio::fs::remove_file(&temp_wav).await;

        let trimmed = full_output.trim().to_string();

        if let Some(ref tx) = token_tx {
            let _ = tx.send(TranslationToken {
                chunk_id,
                token: String::new(),
                is_final: true,
            }).await;
        }

        Ok(TranslationResult {
            chunk_id,
            direction: self.config.direction.to_string(),
            translated_text: trimmed,
            latency_ms: start_time.elapsed().as_millis(),
        })
    }

    /// Simulated inference for testing and benchmarking without local GPU/model.
    async fn infer_mock(
        &self,
        chunk_id: u64,
        token_tx: Option<mpsc::Sender<TranslationToken>>,
    ) -> Result<TranslationResult> {
        let start_time = Instant::now();

        let sample_phrases = match self.config.direction {
            Direction::EnToJa => vec![
                "こんにちは、",
                "本日はリアルタイム翻訳の",
                "デモンストレーションを行っています。",
            ],
            Direction::JaToEn => vec![
                "Hello, ",
                "we are currently demonstrating ",
                "real-time speech translation.",
            ],
            Direction::AsrOnly => vec![
                "Testing ",
                "live audio ",
                "transcription pipeline.",
            ],
        };

        let mut full = String::new();
        for phrase in sample_phrases {
            tokio::time::sleep(tokio::time::Duration::from_millis(150)).await;
            full.push_str(phrase);

            if let Some(ref tx) = token_tx {
                let _ = tx.send(TranslationToken {
                    chunk_id,
                    token: phrase.to_string(),
                    is_final: false,
                }).await;
            }
        }

        if let Some(ref tx) = token_tx {
            let _ = tx.send(TranslationToken {
                chunk_id,
                token: String::new(),
                is_final: true,
            }).await;
        }

        Ok(TranslationResult {
            chunk_id,
            direction: self.config.direction.to_string(),
            translated_text: full,
            latency_ms: start_time.elapsed().as_millis(),
        })
    }
}
