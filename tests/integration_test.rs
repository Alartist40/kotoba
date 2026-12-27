use clap::Parser;
use kotoba::config::{Config, Direction};
use kotoba::pipeline::Pipeline;

#[tokio::test]
async fn test_full_pipeline_mock_execution() {
    let mut config = Config::parse_from(&["kotoba", "--mock", "--no-web"]);
    config.direction = Direction::EnToJa;
    config.chunk_sec = 0.05;

    let pipeline = Pipeline::new(config);

    // Run pipeline for a bounded duration
    let handle = tokio::spawn(async move {
        pipeline.run().await
    });

    // Sleep briefly to let mock chunks stream through
    tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
    handle.abort();
}
