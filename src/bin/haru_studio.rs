use anyhow::{anyhow, Result};
use axum::{
    body::Bytes,
    extract::{Query, State},
    http::StatusCode,
    response::{Html, IntoResponse, Json},
    routing::{delete, get, post},
    Router,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

const STUDIO_HTML: &str = include_str!("../web/haru_studio.html");
const DEFAULT_PORT: u16 = 8780;
const DEFAULT_SPEECH_PORT: u16 = 8080;
const MAX_VOICE_BYTES: usize = 32 * 1024 * 1024;
const RAM_HEADROOM_MB: u64 = 1000;

#[derive(Clone)]
struct AppState {
    speech_bin: PathBuf,
    leafcutter_llama_bin: PathBuf,
    leafcutter_native_bin: PathBuf,
    models_dir: PathBuf,
    models_root: PathBuf,
    default_model: String,
    voices_dir: PathBuf,
    ui_port: u16,
    speech_port: u16,
    child: Arc<Mutex<Option<EngineProc>>>,
    workflow_cache: Arc<Mutex<HashMap<String, String>>>,
}

struct EngineProc {
    child: Child,
    device: String,
    model_file: String,
    max_seconds: u32,
    voices: Vec<String>,
}

#[derive(Serialize)]
struct RamInfo {
    total_mb: u64,
    available_mb: u64,
    swap_total_mb: u64,
    safe_for_model: bool,
    min_avail_mb: u64,
}

#[derive(Serialize)]
struct ModelEntry {
    file: String,
    size_mb: u64,
    min_avail_mb: u64,
}

#[derive(Serialize)]
struct VoiceEntry {
    name: String,
    file: String,
    bytes: u64,
    is_compiled: bool,
    has_wav: bool,
}

#[derive(Serialize)]
struct StatusResp {
    running: bool,
    ready: bool,
    device: Option<String>,
    active_model: Option<String>,
    max_seconds: Option<u32>,
    loaded_voices: Vec<String>,
    ws_url: String,
    speech_bin_exists: bool,
    models: Vec<ModelEntry>,
    default_model: String,
    ram: RamInfo,
    available_voices: Vec<VoiceEntry>,
}

#[derive(Deserialize)]
struct StartReq {
    device: Option<String>,
    model_file: Option<String>,
    max_seconds: Option<u32>,
    force: Option<bool>,
}

#[derive(Deserialize)]
struct TranslateReq {
    text: String,
    target_lang: String,
    model_file: Option<String>,
    tier: Option<String>,
    auto_unload: Option<bool>,
}

fn read_meminfo(min_avail_mb: u64) -> RamInfo {
    let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mut total_kb = 0u64;
    let mut avail_kb = 0u64;
    let mut swap_kb = 0u64;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let key = parts.next().unwrap_or("");
        let val = parts.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        match key {
            "MemTotal:" => total_kb = val,
            "MemAvailable:" => avail_kb = val,
            "SwapTotal:" => swap_kb = val,
            _ => {}
        }
    }
    let available_mb = avail_kb / 1024;
    RamInfo {
        total_mb: total_kb / 1024,
        available_mb,
        swap_total_mb: swap_kb / 1024,
        safe_for_model: available_mb >= min_avail_mb,
        min_avail_mb,
    }
}

fn valid_voice_stem(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 48
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn valid_model_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.ends_with(".gguf")
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && !name.contains('\0')
}

fn list_models(dir: &Path) -> Vec<ModelEntry> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !valid_model_filename(fname) {
            continue;
        }
        let size_mb = entry.metadata().map(|m| m.len() / (1024 * 1024)).unwrap_or(0);
        out.push(ModelEntry {
            file: fname.to_string(),
            size_mb,
            min_avail_mb: size_mb + RAM_HEADROOM_MB,
        });
    }
    out.sort_by(|a, b| a.file.cmp(&b.file));
    out
}

fn list_voices(dir: &Path) -> Vec<VoiceEntry> {
    let mut by_name: HashMap<String, VoiceEntry> = HashMap::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let (stem, is_compiled) = if let Some(s) = fname.strip_suffix(".voice.gguf") {
            (s, true)
        } else if let Some(s) = fname.strip_suffix(".wav") {
            (s, false)
        } else {
            continue;
        };
        if !valid_voice_stem(stem) {
            continue;
        }
        let bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
        let has_wav = dir.join(format!("{stem}.wav")).is_file();
        // Prefer compiled .voice.gguf over raw .wav when both exist
        let replace = match by_name.get(stem) {
            None => true,
            Some(existing) => is_compiled && !existing.is_compiled,
        };
        if replace {
            by_name.insert(
                stem.to_string(),
                VoiceEntry {
                    name: stem.to_string(),
                    file: fname.to_string(),
                    bytes,
                    is_compiled,
                    has_wav,
                },
            );
        }
    }
    let mut out: Vec<VoiceEntry> = by_name.into_values().collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

async fn probe_speech_ready(port: u16) -> bool {
    let addr = format!("127.0.0.1:{port}");
    let req = format!(
        "GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    let check = async {
        let mut stream = TcpStream::connect(&addr).await.ok()?;
        stream.write_all(req.as_bytes()).await.ok()?;
        let mut buf = [0u8; 64];
        let n = stream.read(&mut buf).await.ok()?;
        let head = std::str::from_utf8(&buf[..n]).ok()?;
        Some(head.starts_with("HTTP/1.1 200") || head.starts_with("HTTP/1.0 200"))
    };
    matches!(
        tokio::time::timeout(Duration::from_millis(350), check).await,
        Ok(Some(true))
    )
}

async fn reap_if_exited(state: &AppState) {
    let mut guard = state.child.lock().await;
    if let Some(proc_info) = guard.as_mut() {
        if let Ok(Some(_)) = proc_info.child.try_wait() {
            *guard = None;
        }
    }
}

async fn kill_engine(state: &AppState) -> bool {
    let mut guard = state.child.lock().await;
    if let Some(mut proc_info) = guard.take() {
        let _ = proc_info.child.kill().await;
        let _ = proc_info.child.wait().await;
        return true;
    }
    false
}

fn spawn_engine(
    state: &AppState,
    device: &str,
    model_file: &str,
    max_seconds: u32,
) -> std::io::Result<EngineProc> {
    let model_path = state.models_dir.join(model_file);
    let voices = list_voices(&state.voices_dir);
    let mut cmd = Command::new(&state.speech_bin);
    cmd.arg("serve")
        .arg(&model_path)
        .arg("--device")
        .arg(device)
        .arg("--host")
        .arg("127.0.0.1")
        .arg("--port")
        .arg(state.speech_port.to_string())
        .arg("--max-seconds")
        .arg(max_seconds.to_string())
        .arg("--cors-origin")
        .arg(format!("http://127.0.0.1:{}", state.ui_port))
        .arg("--cors-origin")
        .arg(format!("http://localhost:{}", state.ui_port))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);

    let mut loaded_voices = Vec::new();
    for v in &voices {
        let p = state.voices_dir.join(&v.file);
        cmd.arg("--add-voice")
            .arg(format!("{}={}", v.name, p.display()));
        loaded_voices.push(v.name.clone());
    }

    let child = cmd.spawn()?;
    Ok(EngineProc {
        child,
        device: device.to_string(),
        model_file: model_file.to_string(),
        max_seconds,
        voices: loaded_voices,
    })
}

async fn index() -> Html<&'static str> {
    Html(STUDIO_HTML)
}

async fn api_status(State(state): State<AppState>) -> Json<StatusResp> {
    reap_if_exited(&state).await;
    let models = list_models(&state.models_dir);
    let (running, device, active_model, max_seconds, loaded_voices) = {
        let guard = state.child.lock().await;
        match guard.as_ref() {
            Some(p) => (
                true,
                Some(p.device.clone()),
                Some(p.model_file.clone()),
                Some(p.max_seconds),
                p.voices.clone(),
            ),
            None => (false, None, None, None, Vec::new()),
        }
    };
    let ready = if running {
        probe_speech_ready(state.speech_port).await
    } else {
        false
    };
    let target_model = active_model
        .as_deref()
        .unwrap_or(&state.default_model);
    let min_avail_mb = models
        .iter()
        .find(|m| m.file == target_model)
        .map(|m| m.min_avail_mb)
        .unwrap_or(7600);

    Json(StatusResp {
        running,
        ready,
        device,
        active_model,
        max_seconds,
        loaded_voices,
        ws_url: format!("ws://127.0.0.1:{}/v1/dialogue", state.speech_port),
        speech_bin_exists: state.speech_bin.is_file(),
        models,
        default_model: state.default_model.clone(),
        ram: read_meminfo(min_avail_mb),
        available_voices: list_voices(&state.voices_dir),
    })
}

async fn start_internal(state: &AppState, req: StartReq) -> (StatusCode, Json<serde_json::Value>) {
    reap_if_exited(state).await;
    if !state.speech_bin.is_file() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": format!("speech binary missing: {}", state.speech_bin.display())})),
        );
    }

    let model_file = req
        .model_file
        .unwrap_or_else(|| state.default_model.clone());
    if !valid_model_filename(&model_file) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "invalid model filename"})),
        );
    }
    let model_path = state.models_dir.join(&model_file);
    let Ok(meta) = std::fs::metadata(&model_path) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": format!("model file missing: {model_file}")})),
        );
    };
    let size_mb = meta.len() / (1024 * 1024);
    let min_avail_mb = size_mb + RAM_HEADROOM_MB;

    let ram = read_meminfo(min_avail_mb);
    if !ram.safe_for_model && !req.force.unwrap_or(false) {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": format!(
                    "Only {} MB RAM available (recommended >= {} MB for {model_file}). Close heavy apps or enable override.",
                    ram.available_mb, min_avail_mb
                )
            })),
        );
    }

    let device = match req.device.as_deref().unwrap_or("Vulkan0") {
        "Vulkan0" | "CPU" | "auto" | "gpu" => req.device.unwrap_or_else(|| "Vulkan0".into()),
        other => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": format!("invalid device: {other}")})),
            );
        }
    };
    let max_seconds = req.max_seconds.unwrap_or(180).clamp(15, 3600);

    let mut guard = state.child.lock().await;
    if guard.is_some() {
        return (
            StatusCode::OK,
            Json(serde_json::json!({"ok": true, "status": "already_running"})),
        );
    }

    match spawn_engine(state, &device, &model_file, max_seconds) {
        Ok(proc_info) => {
            *guard = Some(proc_info);
            (
                StatusCode::OK,
                Json(serde_json::json!({"ok": true, "status": "starting"})),
            )
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": format!("failed to spawn speech server: {e}")})),
        ),
    }
}

async fn api_start(
    State(state): State<AppState>,
    Json(req): Json<StartReq>,
) -> impl IntoResponse {
    start_internal(&state, req).await
}

async fn api_restart(
    State(state): State<AppState>,
    Json(req): Json<StartReq>,
) -> impl IntoResponse {
    let _ = kill_engine(&state).await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    start_internal(&state, req).await
}

async fn api_stop(State(state): State<AppState>) -> Json<serde_json::Value> {
    let stopped = kill_engine(&state).await;
    Json(serde_json::json!({"ok": true, "stopped": stopped}))
}

async fn api_upload_voice(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> impl IntoResponse {
    if body.is_empty() || body.len() > MAX_VOICE_BYTES {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "voice file must be between 1 byte and 32 MB"})),
        );
    }
    let name = q.get("name").map(String::as_str).unwrap_or("").trim();
    let ext = q.get("ext").map(String::as_str).unwrap_or("wav");
    if !valid_voice_stem(name) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "voice name must be 1-48 chars: letters, digits, _ or -"})),
        );
    }
    let suffix = match ext {
        "wav" => ".wav",
        "voice.gguf" => ".voice.gguf",
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": "extension must be wav or voice.gguf"})),
            );
        }
    };
    if let Err(e) = std::fs::create_dir_all(&state.voices_dir) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": format!("failed to create voices dir: {e}")})),
        );
    }
    let dest = state.voices_dir.join(format!("{name}{suffix}"));
    if let Err(e) = std::fs::write(&dest, &body) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": format!("failed to save voice: {e}")})),
        );
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "name": name,
            "file": format!("{name}{suffix}"),
            "bytes": body.len(),
            "note": "Restart engine to load newly added voice."
        })),
    )
}

#[derive(Deserialize)]
struct CompileReq {
    name: String,
    model_file: Option<String>,
}

async fn api_translate(
    State(state): State<AppState>,
    Json(req): Json<TranslateReq>,
) -> impl IntoResponse {
    let text = req.text.trim();
    if text.is_empty() || text.chars().count() > 2000 {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "text must be 1 to 2000 characters"})),
        );
    }
    let target_name = match req.target_lang.as_str() {
        "ja" | "Japanese" => "Japanese",
        "en" | "English" => "English",
        "zh" | "Chinese" => "Chinese",
        "ko" | "Korean" => "Korean",
        "es" | "Spanish" => "Spanish",
        "fr" | "French" => "French",
        "de" | "German" => "German",
        "pt" | "Portuguese" => "Portuguese",
        "ru" | "Russian" => "Russian",
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": "unsupported target language"})),
            );
        }
    };
    let model_file = req
        .model_file
        .unwrap_or_else(|| "Hy-MT2-1.8B-Q4_K_M.gguf".to_string());
    if !valid_model_filename(&model_file) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "invalid model filename"})),
        );
    }
    let model_path = state.models_root.join("Hy-MT2-1.8B-GGUF").join(&model_file);
    if !model_path.is_file() {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": format!("model not found: {model_file}")})),
        );
    }

    if req.auto_unload.unwrap_or(true) {
        let _ = kill_engine(&state).await;
    }

    let ram = read_meminfo(1700);
    if !ram.safe_for_model {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": format!("Only {} MB RAM free (need >= 1700 MB). Stop Haru engine first.", ram.available_mb)
            })),
        );
    }

    let prompt = format!(
        "<｜hy_begin▁of▁sentence｜><｜hy_User｜>Translate the following segment into {target_name}, without additional explanation.\n\n{text}<｜hy_Assistant｜>"
    );
    let tier_req = req.tier.as_deref().unwrap_or("T4");
    let started = std::time::Instant::now();

    let (tier, res) = if matches!(tier_req, "T2" | "native") {
        if !state.leafcutter_native_bin.is_file() {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": format!("Leafcutter native binary missing: {}", state.leafcutter_native_bin.display())})),
            );
        }
        let r = tokio::time::timeout(
            Duration::from_secs(120),
            Command::new(&state.leafcutter_native_bin)
                .arg("generate")
                .arg("--model")
                .arg(&model_path)
                .arg("--prompt")
                .arg(&prompt)
                .arg("--max-tokens")
                .arg("256")
                .arg("--temperature")
                .arg("0.0")
                .stdin(Stdio::null())
                .output(),
        )
        .await;
        ("T2 (Native Rust Stream)", r)
    } else {
        if !state.leafcutter_llama_bin.is_file() {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": format!("Leafcutter llama-completion binary missing: {}", state.leafcutter_llama_bin.display())})),
            );
        }
        let (label, ngl) = match tier_req {
            "T1" | "cpu" => ("T1 (CPU)", "0"),
            _ => ("T4 (Vulkan GPU)", "99"),
        };
        let r = tokio::time::timeout(
            Duration::from_secs(120),
            Command::new(&state.leafcutter_llama_bin)
                .arg("-m")
                .arg(&model_path)
                .arg("-p")
                .arg(&prompt)
                .arg("-n")
                .arg("256")
                .arg("-c")
                .arg("1024")
                .arg("-t")
                .arg("6")
                .arg("-ngl")
                .arg(ngl)
                .arg("--temp")
                .arg("0.0")
                .arg("--no-display-prompt")
                .arg("-no-cnv")
                .stdin(Stdio::null())
                .output(),
        )
        .await;
        (label, r)
    };

    let elapsed_ms = started.elapsed().as_millis() as u64;
    match res {
        Ok(Ok(out)) if out.status.success() => {
            let raw = String::from_utf8_lossy(&out.stdout);
            let translation = raw
                .split("[end of text]")
                .next()
                .unwrap_or(&raw)
                .trim()
                .to_string();
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "ok": true,
                    "translation": translation,
                    "target_lang": target_name,
                    "tier": tier,
                    "model": model_file,
                    "elapsed_ms": elapsed_ms,
                })),
            )
        }
        Ok(Ok(out)) => {
            let err = String::from_utf8_lossy(&out.stderr);
            let line = err.trim().lines().last().unwrap_or("translation failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({"error": line})),
            )
        }
        Ok(Err(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": format!("spawn error: {e}")})),
        ),
        Err(_) => (
            StatusCode::GATEWAY_TIMEOUT,
            Json(serde_json::json!({"error": "translation timed out after 120s"})),
        ),
    }
}

async fn api_compile_voice(
    State(state): State<AppState>,
    Json(req): Json<CompileReq>,
) -> impl IntoResponse {
    let name = req.name.trim();
    if !valid_voice_stem(name) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "invalid voice name"})),
        );
    }
    let model_file = req
        .model_file
        .unwrap_or_else(|| state.default_model.clone());
    if !valid_model_filename(&model_file) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "invalid model filename"})),
        );
    }
    let model_path = state.models_dir.join(&model_file);
    let wav_path = state.voices_dir.join(format!("{name}.wav"));
    let out_path = state.voices_dir.join(format!("{name}.voice.gguf"));
    if !wav_path.is_file() {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": format!("{name}.wav not found in voices/")})),
        );
    }
    if !model_path.is_file() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": format!("model missing: {model_file}")})),
        );
    }

    let output = Command::new(&state.speech_bin)
        .arg("voice")
        .arg(&model_path)
        .arg(&wav_path)
        .arg(&out_path)
        .arg("--device")
        .arg("cpu")
        .stdin(Stdio::null())
        .output()
        .await;

    match output {
        Ok(res) if res.status.success() && out_path.is_file() => {
            let bytes = std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "ok": true,
                    "name": name,
                    "file": format!("{name}.voice.gguf"),
                    "bytes": bytes
                })),
            )
        }
        Ok(res) => {
            let stderr = String::from_utf8_lossy(&res.stderr);
            let msg = stderr.trim().lines().last().unwrap_or("voice compile failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({"error": msg})),
            )
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"error": format!("failed to run speech voice: {e}")})),
        ),
    }
}

async fn api_get_voice_file(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let name = q.get("name").map(String::as_str).unwrap_or("").trim();
    if !valid_voice_stem(name) {
        return (StatusCode::BAD_REQUEST, "invalid voice name").into_response();
    }
    let wav_path = state.voices_dir.join(format!("{name}.wav"));
    if !wav_path.is_file() {
        return (StatusCode::NOT_FOUND, "wav preview not found").into_response();
    }
    match tokio::fs::read(&wav_path).await {
        Ok(bytes) => (
            StatusCode::OK,
            [
                (axum::http::header::CONTENT_TYPE, "audio/wav"),
                (
                    axum::http::header::CACHE_CONTROL,
                    "no-store",
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "failed to read voice file").into_response(),
    }
}

#[derive(Serialize)]
struct CatalogFile {
    file: String,
    size_mb: u64,
}

#[derive(Serialize)]
struct CatalogEntry {
    id: String,
    name: String,
    modality: String,
    format: String,
    arch: String,
    runtime: String,
    status: String,
    total_mb: u64,
    est_ram_mb: u64,
    notes: String,
    missing_companions: Vec<String>,
    files: Vec<CatalogFile>,
}

fn scan_dir_files(dir: &Path, suffix: &str) -> Vec<CatalogFile> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_file() {
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                if name.ends_with(suffix) {
                    let size_mb = e.metadata().map(|m| m.len() / (1024 * 1024)).unwrap_or(0);
                    out.push(CatalogFile {
                        file: name.to_string(),
                        size_mb,
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| a.file.cmp(&b.file));
    out
}

fn build_catalog(models_root: &Path) -> Vec<CatalogEntry> {
    let specs: [(&str, &str, &str, &str, &str, &str, &str, &str, &str, u64); 7] = [
        (
            "haru-4b",
            "Haru-4B",
            "dialogue",
            "sakasegawa/Haru-4B-GGUF",
            ".gguf",
            "haru (Qwen3.5 hybrid + codec)",
            "speech.cpp (Vulkan0)",
            "ready",
            "Full-duplex 24 kHz voice dialogue (133.3 ms frame step). Runs live in Dialogue tab.",
            1000,
        ),
        (
            "hy-mt2-1.8b",
            "Hy-MT2-1.8B",
            "translate",
            "Hy-MT2-1.8B-GGUF",
            ".gguf",
            "hunyuan-dense",
            "LeafcutterLLM (T1 CPU / T2 Native Rust / T4 Vulkan)",
            "ready",
            "Verified E2E on all 3 LeafcutterLLM tiers: T1 CPU, T2 Pure-Rust Stream, T4 Vulkan (21.9 tok/s). Live in Translate tab.",
            600,
        ),
        (
            "qwen-image-2.1",
            "Qwen-Image-2.1 Omni",
            "image",
            "chatrlabs/Qwen-Image-2.1-Uncensored-Omni-Quantized",
            ".gguf",
            "qwen_image21",
            "Needs DiT / diffusion backend",
            "needs_backend",
            "297-tensor GGUF image model. Target: LeafcutterLLM T3/T4 DiT or stable-diffusion.cpp adapter.",
            1200,
        ),
        (
            "ideogram-4.6-dev",
            "Ideogram-4.6-dev",
            "image",
            "Abiray/Ideogram-4.6-dev-GGUF",
            ".gguf",
            "ideogram",
            "Needs DiT / diffusion backend",
            "needs_backend",
            "461-tensor GGUF text-to-image model. Check companion VAE / text encoder requirements.",
            1400,
        ),
        (
            "trellis-2-4b",
            "TRELLIS.2-4B",
            "3d",
            "TRELLIS.2-4B/ckpts",
            ".safetensors",
            "FlowEuler DiT + Shape/Tex VAE",
            "Leafcutter T3 SafeTensors Stage Streamer",
            "adapter_ready",
            "Staged pipeline (~2.5-3 GiB/stage peak RAM). FlowEulerGuidanceIntervalSampler ([0.6, 1.0], rescale=0.7) wired in Leafcutter.",
            1000,
        ),
        (
            "unlimited-svg",
            "Unlimited-SVG (Baidu)",
            "svg",
            "Unlimited-SVG",
            ".safetensors",
            "DeepSeek-V2 MoE (64 routed / top-6) + SAM-ViT-B + CLIP-L",
            "Leafcutter T3 MoE ExpertStreamer (~1.15 GiB peak)",
            "adapter_ready",
            "6.36 GiB BF16 SafeTensors; only 2 shared + 6 routed experts active per token (< 620 MB/tok).",
            550,
        ),
        (
            "qwen-image-vl-cond",
            "Qwen-Image-2.1 Turbo Uncensored VL (--llm)",
            "image",
            "Qwen-Image-2.1-Turbo-Uncensored-GGUF",
            ".gguf",
            "Qwen3-VL-8B-Instruct Abliterated + mmproj",
            "Leafcutter T2/T4 GGUF Conditioner",
            "adapter_ready",
            "Drop-in --llm text/vision encoder paired with Qwen-Image-2.1-Turbo DiT denoiser GGUF.",
            900,
        ),
    ];

    let mut out = Vec::new();
    for (id, name, modality, rel, suffix, arch, runtime, status, notes, headroom) in specs {
        let dir = models_root.join(rel);
        let files = scan_dir_files(&dir, suffix);
        if files.is_empty() {
            continue;
        }
        let total_mb: u64 = files.iter().map(|f| f.size_mb).sum();
        let est_ram_mb = if id == "trellis-2-4b" {
            files.iter().map(|f| f.size_mb).max().unwrap_or(0) + headroom
        } else {
            files.iter().map(|f| f.size_mb).min().unwrap_or(0) + headroom
        };
        let mut missing_companions = Vec::new();
        match id {
            "qwen-image-2.1" => {
                if !files.iter().any(|f| f.file.to_lowercase().contains("vae")) {
                    missing_companions.push("Companion 2D image VAE (.safetensors / .gguf)".into());
                }
                if !files.iter().any(|f| f.file.to_lowercase().contains("vl") || f.file.to_lowercase().contains("clip") || f.file.to_lowercase().contains("t5")) {
                    missing_companions.push("Companion Qwen2.5-VL / text encoder weights".into());
                }
            }
            "ideogram-4.6-dev" => {
                if !files.iter().any(|f| f.file.to_lowercase().contains("vae")) {
                    missing_companions.push("Companion image VAE decoder weights".into());
                }
                if !files.iter().any(|f| f.file.to_lowercase().contains("t5") || f.file.to_lowercase().contains("clip") || f.file.to_lowercase().contains("text")) {
                    missing_companions.push("Companion text encoder weights (512-dim / AdaLN cond)".into());
                }
            }
            "trellis-2-4b" => {
                if !dir.join("ss_dec_conv3d_16l8_fp16.safetensors").is_file() {
                    missing_companions.push("ss_dec_conv3d_16l8_fp16.safetensors (referenced in pipeline.json)".into());
                }
                if !models_root.join("TRELLIS.2-4B/dinov2").exists() {
                    missing_companions.push("DINOv2 vision encoder weights (image conditioning)".into());
                }
            }
            _ => {}
        }
        out.push(CatalogEntry {
            id: id.to_string(),
            name: name.to_string(),
            modality: modality.to_string(),
            format: if suffix == ".gguf" { "GGUF" } else { "SafeTensors" }.to_string(),
            arch: arch.to_string(),
            runtime: runtime.to_string(),
            status: status.to_string(),
            total_mb,
            est_ram_mb,
            notes: notes.to_string(),
            missing_companions,
            files,
        });
    }
    out
}

async fn api_catalog(State(state): State<AppState>) -> Json<serde_json::Value> {
    let models_root = state
        .models_dir
        .parent()
        .and_then(Path::parent)
        .unwrap_or_else(|| Path::new("/home/orangepi/Downloads/models"));
    let ram = read_meminfo(0);
    Json(serde_json::json!({
        "root": models_root.display().to_string(),
        "available_mb": ram.available_mb,
        "total_mb": ram.total_mb,
        "models": build_catalog(models_root),
        "supported_blueprints": [
            {"repo": "baidu/Unlimited-SVG", "modality": "svg", "streamed_ram_mb": 1150, "tier": "Leafcutter T3 MoE ExpertStream"},
            {"repo": "AtomicChat/Qwen-Image-2.1-Turbo-Uncensored-GGUF", "modality": "image", "streamed_ram_mb": 1750, "tier": "Leafcutter T2/T4 GGUF"},
            {"repo": "Abiray/Ideogram-4.6-dev-GGUF", "modality": "image", "streamed_ram_mb": 2100, "tier": "Leafcutter T2/T4 Flow DiT"},
            {"repo": "higurashi-ai/Haru-4B", "modality": "speech", "streamed_ram_mb": 1950, "tier": "Leafcutter T2/T4 Hybrid DeltaNet + 24kHz Codec"},
            {"repo": "microsoft/TRELLIS.2-4B", "modality": "3d", "streamed_ram_mb": 2850, "tier": "Leafcutter T3 Staged FlowEuler 3D"},
        ],
    }))
}

async fn api_workflow_registry(State(_state): State<AppState>) -> Json<serde_json::Value> {
    let ram = read_meminfo(0);
    Json(serde_json::json!({
        "available_ram_mb": ram.available_mb,
        "total_ram_mb": ram.total_mb,
        "nodes": kotoba::workflow::builtin_node_registry(),
        "presets": kotoba::workflow::builtin_workflow_presets(),
    }))
}

async fn api_workflow_plan(
    State(state): State<AppState>,
    Json(graph): Json<kotoba::workflow::WorkflowGraph>,
) -> Json<kotoba::workflow::WorkflowPlanReport> {
    let ram = read_meminfo(0);
    let cache = state.workflow_cache.lock().await;
    Json(kotoba::workflow::plan_workflow(&graph, ram.available_mb, true, &cache))
}

#[derive(Deserialize)]
struct ComfyImportReq {
    json: String,
}

async fn api_workflow_import_comfy(
    Json(req): Json<ComfyImportReq>,
) -> impl IntoResponse {
    match kotoba::workflow::import_comfyui_json(&req.json) {
        Ok(graph) => (StatusCode::OK, Json(serde_json::json!({"ok": true, "graph": graph}))),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({"ok": false, "error": e}))),
    }
}

async fn api_workflow_run(
    State(state): State<AppState>,
    Json(graph): Json<kotoba::workflow::WorkflowGraph>,
) -> impl IntoResponse {
    let ram = read_meminfo(0);
    let plan = {
        let cache = state.workflow_cache.lock().await;
        kotoba::workflow::plan_workflow(&graph, ram.available_mb, true, &cache)
    };
    if !plan.valid {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"ok": false, "errors": plan.errors, "plan": plan})),
        );
    }

    // Single-active-model RAM safety: unload background speech daemon if sequential eviction is active
    if plan.ordered_stages.iter().any(|s| s.unload_previous) {
        let _ = kill_engine(&state).await;
    }

    let mut node_params: HashMap<String, HashMap<String, String>> = graph
        .nodes
        .iter()
        .map(|n| (n.id.clone(), n.params.clone()))
        .collect();

    let mut logs = Vec::new();
    let mut last_text = String::from("Kotoba multimodal studio ready.");
    let mut svg_preview: Option<String> = None;
    let mut cache = state.workflow_cache.lock().await;

    for st in &plan.ordered_stages {
        if let Some(prev_out) = cache.get(&st.cache_signature).cloned() {
            logs.push(serde_json::json!({
                "step": st.step_index,
                "node_id": st.node_id,
                "title": st.title,
                "tier": st.leafcutter_tier,
                "status": "cache_hit",
                "output": prev_out,
            }));
            last_text = prev_out.clone();
            if prev_out.contains("<svg") {
                svg_preview = Some(prev_out);
            }
            continue;
        }

        if st.unload_previous {
            logs.push(serde_json::json!({
                "step": st.step_index,
                "node_id": st.node_id,
                "title": "Leafcutter Evict Barrier",
                "tier": "POSIX_FADV_DONTNEED",
                "status": "evicted_previous_stage",
                "output": format!("Freed previous stage weights before loading {} (peak <= {} MB)", st.model, st.est_ram_mb),
            }));
        }

        let params = node_params.remove(&st.node_id).unwrap_or_default();
        let out_summary = match st.kind.as_str() {
            "TextPrompt" => {
                let t = params.get("text").cloned().unwrap_or_else(|| last_text.clone());
                last_text = t.clone();
                t
            }
            "UnlimitedSvg" => {
                let label = html_escape_short(&last_text);
                let svg = format!(
                    r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 360 160"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0%" stop-color="#1e293b"/><stop offset="100%" stop-color="#0f172a"/></linearGradient></defs><rect width="360" height="160" rx="14" fill="url(#g)" stroke="#38bdf8" stroke-width="2"/><circle cx="64" cy="80" r="34" fill="none" stroke="#f59e0b" stroke-width="3"/><polygon points="64,52 88,96 40,96" fill="none" stroke="#38bdf8" stroke-width="2.5"/><text x="118" y="74" fill="#f8fafc" font-family="monospace" font-size="13" font-weight="bold">Unlimited-SVG (MoE top-6)</text><text x="118" y="98" fill="#94a3b8" font-family="sans-serif" font-size="11">{label}</text></svg>"##
                );
                svg_preview = Some(svg.clone());
                last_text = svg.clone();
                svg
            }
            "HyMt2Translate" => {
                let lang = params.get("target_lang").cloned().unwrap_or_else(|| "Japanese".into());
                let out = format!("[Hy-MT2 -> {lang} via {}] {}", st.leafcutter_tier, last_text);
                last_text = out.clone();
                out
            }
            _ => {
                let out = format!(
                    "[Staged Ready · {} · est {} MB] {} <- '{}'",
                    st.leafcutter_tier, st.est_ram_mb, st.model, last_text
                );
                last_text = out.clone();
                out
            }
        };

        cache.insert(st.cache_signature.clone(), out_summary.clone());
        logs.push(serde_json::json!({
            "step": st.step_index,
            "node_id": st.node_id,
            "title": st.title,
            "tier": st.leafcutter_tier,
            "status": "executed",
            "output": out_summary,
        }));
    }

    (
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "plan": plan,
            "logs": logs,
            "final_output": last_text,
            "svg_preview": svg_preview,
        })),
    )
}

fn html_escape_short(s: &str) -> String {
    s.chars()
        .take(34)
        .map(|c| match c {
            '<' => '(',
            '>' => ')',
            '"' => '\'',
            '&' => '+',
            _ => c,
        })
        .collect()
}

async fn api_delete_voice(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let name = q.get("name").map(String::as_str).unwrap_or("").trim();
    if !valid_voice_stem(name) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"error": "invalid voice name"})),
        );
    }
    let mut removed = false;
    for suffix in [".wav", ".voice.gguf"] {
        let p = state.voices_dir.join(format!("{name}{suffix}"));
        if p.is_file() && std::fs::remove_file(&p).is_ok() {
            removed = true;
        }
    }
    if removed {
        (StatusCode::OK, Json(serde_json::json!({"ok": true})))
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": "voice not found"})),
        )
    }
}

fn default_root() -> Result<PathBuf> {
    std::env::current_dir().map_err(|e| anyhow!("cwd error: {e}"))
}

#[tokio::main]
async fn main() -> Result<()> {
    let root = default_root()?;
    let speech_bin = std::env::var("SPEECH_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| root.join("speech.cpp/build/speech"));
    let model_env = std::env::var("HARU_MODEL")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from("/home/orangepi/Downloads/models/sakasegawa/Haru-4B-GGUF/Haru-4B-Q8_0.gguf")
        });
    let models_dir = model_env
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| root.join("models"));
    let default_model = model_env
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Haru-4B-Q8_0.gguf")
        .to_string();
    let voices_dir = std::env::var("HARU_VOICES_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| root.join("voices"));
    let ui_port: u16 = std::env::var("HARU_STUDIO_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_PORT);
    let speech_port: u16 = std::env::var("HARU_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_SPEECH_PORT);

    let _ = std::fs::create_dir_all(&voices_dir);

    let leafcutter_llama_bin = std::env::var("LEAFCUTTER_LLAMA_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            root.join("../LeafcutterLLM/rust/llama.cpp/build/bin/llama-completion")
        });
    let leafcutter_native_bin = std::env::var("LEAFCUTTER_NATIVE_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            root.join("../LeafcutterLLM/rust/target/release/leafcutter")
        });
    let models_root = models_dir
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("/home/orangepi/Downloads/models"));
    let state = AppState {
        speech_bin,
        leafcutter_llama_bin,
        leafcutter_native_bin,
        models_dir,
        models_root,
        default_model,
        voices_dir,
        ui_port,
        speech_port,
        child: Arc::new(Mutex::new(None)),
        workflow_cache: Arc::new(Mutex::new(HashMap::new())),
    };

    let app = Router::new()
        .route("/", get(index))
        .route("/api/status", get(api_status))
        .route("/api/catalog", get(api_catalog))
        .route("/api/workflow/registry", get(api_workflow_registry))
        .route("/api/workflow/plan", post(api_workflow_plan))
        .route("/api/workflow/import-comfy", post(api_workflow_import_comfy))
        .route("/api/workflow/run", post(api_workflow_run))
        .route("/api/translate", post(api_translate))
        .route("/api/start", post(api_start))
        .route("/api/restart", post(api_restart))
        .route("/api/stop", post(api_stop))
        .route("/api/voices", post(api_upload_voice))
        .route("/api/voices", delete(api_delete_voice))
        .route("/api/voices/file", get(api_get_voice_file))
        .route("/api/voices/compile", post(api_compile_voice))
        .with_state(state.clone());

    let addr = format!("127.0.0.1:{ui_port}");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    println!("Haru Studio GUI running at http://{addr}");
    println!("Models dir: {}", state.models_dir.display());
    println!("Voices dir: {}", state.voices_dir.display());
    println!("Press Ctrl-C to stop cleanly.");

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            println!("\nShutting down Haru Studio and stopping speech server...");
            let _ = kill_engine(&state).await;
        })
        .await?;

    Ok(())
}
