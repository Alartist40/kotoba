use kotoba::web::{SubtitleEvent, INDEX_HTML};
use tokio::sync::broadcast;

#[test]
fn test_embedded_html() {
    assert!(INDEX_HTML.contains("Kotoba Live Subtitles"));
    assert!(INDEX_HTML.contains("liveText"));
    assert!(INDEX_HTML.contains("EventSource"));
}

#[tokio::test]
async fn test_web_broadcast_event() {
    let (tx, mut rx) = broadcast::channel::<SubtitleEvent>(16);

    let event = SubtitleEvent {
        chunk_id: 42,
        text: "こんにちは".to_string(),
        latency_ms: 180,
        is_partial: false,
        is_final: true,
    };

    tx.send(event).unwrap();
    let received = rx.recv().await.unwrap();

    assert_eq!(received.chunk_id, 42);
    assert_eq!(received.text, "こんにちは");
    assert_eq!(received.latency_ms, 180);
    assert!(received.is_final);
}
