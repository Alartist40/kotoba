use clap::Parser;
use kotoba::config::{Config, Direction};
use kotoba::engine::{LfmEngine, TranslationToken};
use std::path::Path;
use tokio::sync::mpsc;

#[tokio::test]
async fn test_system_prompts() {
    assert_eq!(
        LfmEngine::get_system_prompt(Direction::EnToJa),
        "Translate the following speech from English to Japanese in text form."
    );
    assert_eq!(
        LfmEngine::get_system_prompt(Direction::JaToEn),
        "Translate the following speech from Japanese to English in text form."
    );
    assert_eq!(
        LfmEngine::get_system_prompt(Direction::AsrOnly),
        "Perform ASR."
    );
}

#[tokio::test]
async fn test_cli_args_formatting() {
    let args = LfmEngine::format_cli_args(
        Path::new("models/model.gguf"),
        Path::new("models/mmproj.gguf"),
        Path::new("/tmp/test.wav"),
        Direction::EnToJa,
        4,
    );

    assert_eq!(args[0], "-m");
    assert_eq!(args[1], "models/model.gguf");
    assert_eq!(args[2], "-mm");
    assert_eq!(args[3], "models/mmproj.gguf");
    assert_eq!(args[4], "--audio");
    assert_eq!(args[5], "/tmp/test.wav");
    assert!(args.contains(&"--no-warmup".to_string()));
    assert!(args.contains(&"<__media__>".to_string()));
}

#[tokio::test]
async fn test_mock_inference() {
    let mut config = Config::parse_from(&["kotoba", "--mock"]);
    config.direction = Direction::EnToJa;
    let engine = LfmEngine::new(config);

    let (tx, mut rx) = mpsc::channel::<TranslationToken>(16);
    let result = engine.infer_chunk(1, &[0u8; 100], Some(tx)).await.unwrap();

    assert_eq!(result.chunk_id, 1);
    assert!(!result.translated_text.is_empty());

    let mut token_count = 0;
    while let Ok(token) = rx.try_recv() {
        if !token.token.is_empty() {
            token_count += 1;
        }
    }
    assert!(token_count > 0);
}
