use clap::{Parser, ValueEnum};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Direction {
    #[value(name = "en-ja")]
    EnToJa,
    #[value(name = "ja-en")]
    JaToEn,
    #[value(name = "asr-only")]
    AsrOnly,
}

impl std::fmt::Display for Direction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Direction::EnToJa => write!(f, "English -> Japanese"),
            Direction::JaToEn => write!(f, "Japanese -> English"),
            Direction::AsrOnly => write!(f, "ASR Only"),
        }
    }
}

#[derive(Parser, Debug, Clone)]
#[command(name = "kotoba", about = "Fast live EN<->JP speech translation for Orange Pi")]
pub struct Config {
    /// Path to GGUF model (LFM3-Audio-2B-Q4_K_M.gguf)
    #[arg(short, long, default_value = "models/LFM3-Audio-2B-Q4_K_M.gguf")]
    pub model: PathBuf,

    /// Path to multimodal projector (mmproj-LFM3-Audio-2B-Q8_0.gguf)
    #[arg(long, default_value = "models/mmproj-LFM3-Audio-2B-Q8_0.gguf")]
    pub mmproj: PathBuf,

    /// Path to llama-mtmd-cli binary
    #[arg(long, default_value = "llama-mtmd-cli")]
    pub llama_bin: String,

    /// Translation direction
    #[arg(short, long, value_enum, default_value_t = Direction::EnToJa)]
    pub direction: Direction,

    /// Audio chunk duration in seconds (1.0 to 3.0)
    #[arg(long, default_value_t = 2.0)]
    pub chunk_sec: f32,

    /// Enable Piper TTS output
    #[arg(long, default_value_t = false)]
    pub tts: bool,

    /// Piper TTS binary path
    #[arg(long, default_value = "piper")]
    pub piper_bin: String,

    /// Piper TTS model path
    #[arg(long)]
    pub piper_model: Option<PathBuf>,

    /// Piper TTS config path
    #[arg(long)]
    pub piper_config: Option<PathBuf>,

    /// Web streaming server port (for audience/listeners on LAN)
    #[arg(long, default_value_t = 8080)]
    pub web_port: u16,

    /// Disable web viewer server
    #[arg(long, default_value_t = false)]
    pub no_web: bool,

    /// CPU threads for llama.cpp inference
    #[arg(short, long, default_value_t = 4)]
    pub threads: u32,

    /// Run in dry-run/mock mode for testing without real mic or model
    #[arg(long, default_value_t = false)]
    pub mock: bool,

    /// Path to a test audio file instead of live microphone capture
    #[arg(long)]
    pub audio_file: Option<PathBuf>,
}
