use kotoba::audio::{create_wav, AudioChunk, AudioStreamer, DEFAULT_BITS_PER_SAMPLE, DEFAULT_CHANNELS, DEFAULT_SAMPLE_RATE};
use tokio::sync::mpsc;

#[tokio::test]
async fn test_wav_header_generation() {
    let raw_pcm = vec![0u8; 32000]; // 1 second of 16kHz 16-bit mono
    let wav = create_wav(&raw_pcm, DEFAULT_SAMPLE_RATE, DEFAULT_CHANNELS, DEFAULT_BITS_PER_SAMPLE);

    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(&wav[12..16], b"fmt ");
    assert_eq!(&wav[36..40], b"data");

    // Header size (44) + PCM length (32000)
    assert_eq!(wav.len(), 44 + 32000);

    let subchunk2_size = u32::from_le_bytes(wav[40..44].try_into().unwrap());
    assert_eq!(subchunk2_size, 32000);
}

#[tokio::test]
async fn test_mock_audio_streamer() {
    let streamer = AudioStreamer::new();
    let (tx, mut rx) = mpsc::channel::<AudioChunk>(8);

    // Stream 2 chunks of 0.1s
    let handle = streamer.start_mock(0.1, 2, tx);
    handle.await.unwrap().unwrap();

    let chunk1 = rx.recv().await.expect("Expected chunk 1");
    assert_eq!(chunk1.id, 1);
    assert!(chunk1.wav_bytes.len() > 44);

    let chunk2 = rx.recv().await.expect("Expected chunk 2");
    assert_eq!(chunk2.id, 2);
}
