use std::io::{self, Write};

pub struct TerminalUi;

impl TerminalUi {
    pub fn print_banner(direction: &str, mock: bool) {
        println!("\x1b[36m=========================================================\x1b[0m");
        println!("\x1b[1m\x1b[37m           KOTOBA: Real-Time Speech Translator           \x1b[0m");
        println!("\x1b[36m=========================================================\x1b[0m");
        println!(" Mode     : \x1b[1m\x1b[33m{}\x1b[0m", direction);
        println!(
            " Engine   : {}",
            if mock {
                "\x1b[35mMOCK / SIMULATED\x1b[0m"
            } else {
                "\x1b[32mLFM3-Audio-2B (GGUF)\x1b[0m"
            }
        );
        println!(" Audio    : 16kHz 16-bit Mono Chunking");
        println!("\x1b[36m---------------------------------------------------------\x1b[0m");
        println!("\x1b[90mPress Ctrl+C to stop.\n\x1b[0m");
    }

    pub fn print_chunk_header(chunk_id: u64) {
        print!("\x1b[1m\x1b[34m[Chunk #{:03}]\x1b[0m ", chunk_id);
        let _ = io::stdout().flush();
    }

    pub fn print_token(token: &str) {
        print!("\x1b[32m{}\x1b[0m", token);
        let _ = io::stdout().flush();
    }

    pub fn print_chunk_finish(latency_ms: u128) {
        println!(" \x1b[90m({}ms)\x1b[0m", latency_ms);
        let _ = io::stdout().flush();
    }

    pub fn print_error(msg: &str) {
        eprintln!("\x1b[1m\x1b[31m[ERROR]\x1b[0m {}", msg);
    }
}
