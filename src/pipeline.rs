use crate::audio::{AudioChunk, AudioStreamer};
use crate::config::Config;
use crate::engine::{LfmEngine, TranslationToken};
use crate::tts::PiperTts;
use crate::ui::TerminalUi;
use crate::web::{SubtitleEvent, WebViewerServer};
use anyhow::Result;
use tokio::sync::{broadcast, mpsc};

pub struct Pipeline {
    config: Config,
    streamer: AudioStreamer,
    engine: LfmEngine,
    tts: PiperTts,
    web_tx: broadcast::Sender<SubtitleEvent>,
}

impl Pipeline {
    pub fn new(config: Config) -> Self {
        let (web_tx, _) = broadcast::channel(128);
        let streamer = AudioStreamer::new();
        let engine = LfmEngine::new(config.clone());
        let tts = PiperTts::new(
            config.piper_bin.clone(),
            config.piper_model.clone(),
            config.piper_config.clone(),
            config.tts,
        );

        Self {
            config,
            streamer,
            engine,
            tts,
            web_tx,
        }
    }

    pub async fn run(&self) -> Result<()> {
        TerminalUi::print_banner(&self.config.direction.to_string(), self.config.mock);

        // Start Web streaming server if not disabled
        if !self.config.no_web {
            let web_server = WebViewerServer::new(self.config.web_port, self.web_tx.clone());
            let _ = web_server.start().await;
        }

        let (audio_tx, mut audio_rx) = mpsc::channel::<AudioChunk>(32);

        // Start Audio Input
        if self.config.mock {
            println!("Starting simulated audio streamer (10 chunks)...");
            self.streamer.start_mock(self.config.chunk_sec, 10, audio_tx);
        } else if let Some(ref audio_file) = self.config.audio_file {
            println!("Reading test audio file: {}", audio_file.display());
            let file_bytes = tokio::fs::read(audio_file).await?;
            let chunk = AudioChunk {
                id: 1,
                timestamp_ms: 0,
                duration_sec: self.config.chunk_sec,
                pcm_bytes: file_bytes.clone(),
                wav_bytes: file_bytes,
            };
            audio_tx.send(chunk).await?;
        } else {
            println!("Listening on microphone via arecord...");
            self.streamer.start_mic(self.config.chunk_sec, audio_tx);
        }

        // Process audio chunks as they arrive
        while let Some(chunk) = audio_rx.recv().await {
            TerminalUi::print_chunk_header(chunk.id);

            let (token_tx, mut token_rx) = mpsc::channel::<TranslationToken>(64);
            let web_tx = self.web_tx.clone();
            let chunk_id = chunk.id;

            // Spawn token printer & web event dispatcher
            let token_handler = tokio::spawn(async move {
                let mut accumulated = String::new();
                while let Some(token_info) = token_rx.recv().await {
                    if !token_info.token.is_empty() {
                        TerminalUi::print_token(&token_info.token);
                        accumulated.push_str(&token_info.token);

                        let _ = web_tx.send(SubtitleEvent {
                            chunk_id,
                            text: accumulated.clone(),
                            latency_ms: 0,
                            is_partial: true,
                            is_final: false,
                        });
                    }
                }
                accumulated
            });

            let result = self.engine.infer_chunk(chunk.id, &chunk.wav_bytes, Some(token_tx)).await?;
            let _ = token_handler.await;

            TerminalUi::print_chunk_finish(result.latency_ms);

            // Final event broadcast for web viewers
            let _ = self.web_tx.send(SubtitleEvent {
                chunk_id: result.chunk_id,
                text: result.translated_text.clone(),
                latency_ms: result.latency_ms,
                is_final: false, // will be rendered as finished
                is_partial: false,
            });

            // Speak if TTS enabled
            if self.tts.is_enabled() {
                let _ = self.tts.speak(&result.translated_text).await;
            }
        }

        Ok(())
    }
}
