use clap::Parser;
use kotoba::config::Config;
use kotoba::pipeline::Pipeline;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config = Config::parse();
    let pipeline = Pipeline::new(config);
    pipeline.run().await
}
