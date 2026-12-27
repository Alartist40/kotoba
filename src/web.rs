use anyhow::Result;
use axum::{
    extract::State,
    response::{
        sse::{Event, KeepAlive, Sse},
        Html,
    },
    routing::get,
    Router,
};
use std::convert::Infallible;
use std::sync::Arc;
use tokio::sync::broadcast;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;
use tower_http::cors::CorsLayer;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SubtitleEvent {
    pub chunk_id: u64,
    pub text: String,
    pub latency_ms: u128,
    pub is_partial: bool,
    pub is_final: bool,
}

#[derive(Clone)]
pub struct WebState {
    pub tx: broadcast::Sender<SubtitleEvent>,
}

pub const INDEX_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1.0">
    <title>Kotoba: Live Speech Subtitles</title>
    <style>
        :root {
            --bg: #0d1117;
            --card: #161b22;
            --border: #30363d;
            --text: #e6edf3;
            --muted: #8b949e;
            --accent: #58a6ff;
            --green: #3fb950;
        }
        body {
            font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif;
            background-color: var(--bg);
            color: var(--text);
            margin: 0;
            padding: 20px;
            display: flex;
            flex-direction: column;
            align-items: center;
            min-height: 100vh;
        }
        .header {
            width: 100%;
            max-width: 800px;
            display: flex;
            justify-content: space-between;
            align-items: center;
            padding-bottom: 16px;
            border-bottom: 1px solid var(--border);
            margin-bottom: 24px;
        }
        h1 {
            margin: 0;
            font-size: 1.5rem;
            color: var(--accent);
            display: flex;
            align-items: center;
            gap: 10px;
        }
        .status-dot {
            width: 10px;
            height: 10px;
            border-radius: 50%;
            background-color: var(--green);
            box-shadow: 0 0 8px var(--green);
        }
        .container {
            width: 100%;
            max-width: 800px;
            display: flex;
            flex-direction: column;
            gap: 16px;
        }
        .live-card {
            background-color: var(--card);
            border: 2px solid var(--accent);
            border-radius: 12px;
            padding: 24px;
            min-height: 120px;
            box-shadow: 0 8px 24px rgba(0,0,0,0.5);
            display: flex;
            flex-direction: column;
            justify-content: center;
        }
        .live-label {
            font-size: 0.8rem;
            text-transform: uppercase;
            letter-spacing: 0.1em;
            color: var(--accent);
            margin-bottom: 8px;
            font-weight: 600;
        }
        .live-text {
            font-size: 1.8rem;
            font-weight: 600;
            line-height: 1.4;
            color: #ffffff;
            min-height: 2.4em;
        }
        .history {
            display: flex;
            flex-direction: column-reverse;
            gap: 12px;
            margin-top: 16px;
        }
        .history-item {
            background-color: var(--card);
            border: 1px solid var(--border);
            border-radius: 8px;
            padding: 16px;
            animation: fadeIn 0.3s ease-in-out;
        }
        .history-meta {
            font-size: 0.75rem;
            color: var(--muted);
            margin-bottom: 4px;
        }
        .history-text {
            font-size: 1.1rem;
            color: var(--text);
        }
        @keyframes fadeIn {
            from { opacity: 0; transform: translateY(-8px); }
            to { opacity: 1; transform: translateY(0); }
        }
    </style>
</head>
<body>
    <div class="header">
        <h1><div class="status-dot"></div>Kotoba Live Subtitles</h1>
        <div id="stats" style="color: var(--muted); font-size: 0.9rem;">Connected</div>
    </div>
    <div class="container">
        <div class="live-card">
            <div class="live-label">Streaming Now</div>
            <div id="liveText" class="live-text">Listening...</div>
        </div>
        <div class="history" id="history"></div>
    </div>

    <script>
        const liveText = document.getElementById("liveText");
        const historyContainer = document.getElementById("history");
        const stats = document.getElementById("stats");

        const evtSource = new EventSource("/events");

        evtSource.onmessage = function(event) {
            try {
                const data = JSON.parse(event.data);
                if (data.is_partial) {
                    liveText.textContent = data.text;
                } else {
                    liveText.textContent = data.text;
                    stats.textContent = `Latency: ${data.latency_ms}ms`;

                    const item = document.createElement("div");
                    item.className = "history-item";
                    item.innerHTML = `
                        <div class="history-meta">Chunk #${data.chunk_id} • ${data.latency_ms}ms</div>
                        <div class="history-text">${data.text}</div>
                    `;
                    historyContainer.appendChild(item);
                }
            } catch (e) {
                console.error("Parse error:", e);
            }
        };

        evtSource.onerror = function() {
            stats.textContent = "Reconnecting...";
        };
    </script>
</body>
</html>"#;

async fn index_handler() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn sse_handler(
    State(state): State<Arc<WebState>>,
) -> Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>>> {
    let rx = state.tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(event) => {
            let json = serde_json::to_string(&event).unwrap_or_default();
            Some(Ok(Event::default().data(json)))
        }
        Err(_) => None,
    });

    Sse::new(stream).keep_alive(KeepAlive::default())
}

pub struct WebViewerServer {
    port: u16,
    state: Arc<WebState>,
}

impl WebViewerServer {
    pub fn new(port: u16, tx: broadcast::Sender<SubtitleEvent>) -> Self {
        Self {
            port,
            state: Arc::new(WebState { tx }),
        }
    }

    pub async fn start(&self) -> Result<()> {
        let app = Router::new()
            .route("/", get(index_handler))
            .route("/events", get(sse_handler))
            .layer(CorsLayer::permissive())
            .with_state(self.state.clone());

        let addr = format!("0.0.0.0:{}", self.port);
        let listener = tokio::net::TcpListener::bind(&addr).await?;
        println!("  Web Subtitle Viewer: http://localhost:{}", self.port);

        tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app).await {
                eprintln!("[Web] Server error: {}", e);
            }
        });

        Ok(())
    }
}
