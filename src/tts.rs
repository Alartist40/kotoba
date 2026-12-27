use anyhow::Result;
use std::path::PathBuf;
use std::process::Stdio;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

pub struct PiperTts {
    piper_bin: String,
    model_path: Option<PathBuf>,
    config_path: Option<PathBuf>,
    enabled: bool,
}

impl PiperTts {
    pub fn new(
        piper_bin: String,
        model_path: Option<PathBuf>,
        config_path: Option<PathBuf>,
        enabled: bool,
    ) -> Self {
        Self {
            piper_bin,
            model_path,
            config_path,
            enabled,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Synthesizes text to speech using Piper and plays via aplay.
    pub async fn speak(&self, text: &str) -> Result<()> {
        if !self.enabled || text.trim().is_empty() {
            return Ok(());
        }

        let temp_dir = std::env::temp_dir();
        let temp_wav = temp_dir.join(format!("kotoba_tts_{}.wav", std::process::id()));

        let binary = if std::path::Path::new(&self.piper_bin).exists() {
            std::path::Path::new(&self.piper_bin).to_path_buf()
        } else if std::path::Path::new("bin").join(&self.piper_bin).exists() {
            std::path::Path::new("bin").join(&self.piper_bin)
        } else {
            std::path::Path::new(&self.piper_bin).to_path_buf()
        };

        let mut cmd = Command::new(binary);
        if let Some(ref model) = self.model_path {
            cmd.arg("--model").arg(model);
        }
        if let Some(ref config) = self.config_path {
            cmd.arg("--config").arg(config);
        }
        cmd.arg("--output_file").arg(&temp_wav);
        cmd.stdin(Stdio::piped());
        cmd.stdout(Stdio::null());
        cmd.stderr(Stdio::null());

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                eprintln!("[TTS] Piper binary not found or failed to spawn: {}. Skipping audio playback.", e);
                return Ok(());
            }
        };

        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes()).await;
        }

        let status = child.wait().await?;
        if status.success() && temp_wav.exists() {
            // Play using aplay if available
            let _ = Command::new("aplay")
                .arg("-q")
                .arg(&temp_wav)
                .status()
                .await;

            let _ = tokio::fs::remove_file(&temp_wav).await;
        }

        Ok(())
    }
}
