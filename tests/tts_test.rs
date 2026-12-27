use kotoba::tts::PiperTts;

#[tokio::test]
async fn test_tts_disabled() {
    let tts = PiperTts::new("piper".to_string(), None, None, false);
    assert!(!tts.is_enabled());

    let res = tts.speak("Hello world").await;
    assert!(res.is_ok());
}

#[tokio::test]
async fn test_tts_empty_text() {
    let tts = PiperTts::new("piper".to_string(), None, None, true);
    assert!(tts.is_enabled());

    let res = tts.speak("   ").await;
    assert!(res.is_ok());
}
