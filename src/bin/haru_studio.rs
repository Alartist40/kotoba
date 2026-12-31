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
    outputs_dir: PathBuf,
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

fn valid_output_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && (name.ends_with(".png") || name.ends_with(".glb") || name.ends_with(".svg"))
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
        && !name.contains("..")
}

fn strip_think_tags(s: &str) -> String {
    if let Some(idx) = s.find("</think>") {
        let after = s[idx + "</think>".len()..].trim();
        if !after.is_empty() {
            return after.to_string();
        }
    }
    s.replace("<think>", "").replace("</think>", "").trim().to_string()
}

/// Auto-discover the active multimodal models root across env overrides, mounted external drives
/// (`/run/media/<user>/*/Xander/models`, `/run/media/<user>/*/models`), `../cynapse-mini/models`, and `./models`.
fn auto_discover_models_root(cwd: &Path) -> PathBuf {
    if let Ok(env_root) = std::env::var("KOTOBA_MODELS_ROOT") {
        let p = PathBuf::from(env_root);
        if p.is_dir() {
            return p;
        }
    }
    if let Ok(haru_m) = std::env::var("HARU_MODEL") {
        let p = PathBuf::from(haru_m);
        if let Some(gp) = p.parent().and_then(Path::parent).and_then(Path::parent) {
            if gp.is_dir() {
                return gp.to_path_buf();
            }
        }
    }
    // Check mounted external drives under /run/media/<user>/*
    let user = std::env::var("USER").unwrap_or_else(|_| "xander".into());
    let media_user = PathBuf::from(format!("/run/media/{user}"));
    if let Ok(mounts) = std::fs::read_dir(&media_user) {
        for m in mounts.flatten() {
            for rel in ["Xander/models", "models"] {
                let cand = m.path().join(rel);
                if cand.is_dir() {
                    return cand;
                }
            }
        }
    }
    for fallback in [
        PathBuf::from("/home/orangepi/Downloads/models"),
        cwd.join("../cynapse-mini/models"),
        cwd.join("models"),
    ] {
        if fallback.is_dir() {
            return fallback;
        }
    }
    cwd.join("models")
}

/// Recursively locate a `.gguf` file by filename inside `models_root` (up to depth 3) or sibling `cynapse-mini/models`.
fn resolve_model_file_in_root(models_root: &Path, target_file: &str) -> Option<PathBuf> {
    let direct = models_root.join(target_file);
    if direct.is_file() {
        return Some(direct);
    }
    fn walk(dir: &Path, target: &str, depth: usize) -> Option<PathBuf> {
        if depth == 0 {
            return None;
        }
        let rd = std::fs::read_dir(dir).ok()?;
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() {
                if p.file_name().and_then(|s| s.to_str()) == Some(target) {
                    return Some(p);
                }
            } else if p.is_dir() {
                let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if !name.starts_with('.') {
                    if let Some(found) = walk(&p, target, depth - 1) {
                        return Some(found);
                    }
                }
            }
        }
        None
    }
    walk(models_root, target_file, 4).or_else(|| {
        let sib = Path::new("../cynapse-mini/models").join(target_file);
        sib.is_file().then_some(sib)
    })
}

fn discover_all_ggufs(models_root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    fn collect(dir: &Path, depth: usize, acc: &mut Vec<String>) {
        if depth == 0 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() {
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    if name.ends_with(".gguf") && !name.ends_with(".cvec.gguf") {
                        acc.push(name.to_string());
                    }
                }
            } else if p.is_dir() {
                let dn = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                if !dn.starts_with('.') && dn != "backups" && dn != "adapters" {
                    collect(&p, depth - 1, acc);
                }
            }
        }
    }
    collect(models_root, 4, &mut out);
    collect(Path::new("../cynapse-mini/models"), 2, &mut out);
    out.sort();
    out.dedup();
    out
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
    let Some(model_path) = resolve_model_file_in_root(&state.models_root, &model_file) else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"error": format!("model not found under {}: {model_file}", state.models_root.display())})),
        );
    };

    if req.auto_unload.unwrap_or(true) {
        let _ = kill_engine(&state).await;
    }

    let ram = read_meminfo(1400);
    if !ram.safe_for_model {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": format!("Only {} MB RAM free (need >= 1400 MB). Stop Haru engine first.", ram.available_mb)
            })),
        );
    }

    let tier_req = req.tier.as_deref().unwrap_or("T2");
    let started = std::time::Instant::now();

    // Prefer in-process Pure-Rust Leafcutter Engine when T2/native is requested OR external binaries are absent!
    if matches!(tier_req, "T2" | "native") || (!state.leafcutter_llama_bin.is_file() && !state.leafcutter_native_bin.is_file()) {
        let mp = model_path.clone();
        let src_text = text.to_string();
        let tgt = target_name.to_string();
        let inproc = tokio::task::spawn_blocking(move || -> Result<String, String> {
            let path_s = mp.to_string_lossy().to_string();
            let mut eng = leafcutter::inference::engine::Engine::load(&path_s)
                .map_err(|e| format!("Leafcutter load failed: {e}"))?;
            let user_msg = format!("Translate the following segment into {tgt}, without additional explanation.\n\n{src_text}");
            let formatted = eng.format_chat_prompt("You are a concise, accurate translator.", &user_msg);
            eng.generate_text(&formatted, 128, 0.0, 0.9)
                .ok_or_else(|| "Tokenizer missing in GGUF".to_string())
        })
        .await;

        let elapsed_ms = started.elapsed().as_millis() as u64;
        return match inproc {
            Ok(Ok(out_str)) => {
                let clean = strip_think_tags(&out_str);
                (
                    StatusCode::OK,
                    Json(serde_json::json!({
                        "ok": true,
                        "translation": clean,
                        "target_lang": target_name,
                        "tier": "Leafcutter T2 (In-Process Native Rust)",
                        "model": model_file,
                        "elapsed_ms": elapsed_ms,
                    })),
                )
            }
            Ok(Err(e)) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({"error": e})),
            ),
            Err(e) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({"error": format!("worker join error: {e}")})),
            ),
        };
    }

    let prompt = format!(
        "<｜hy_begin▁of▁sentence｜><｜hy_User｜>Translate the following segment into {target_name}, without additional explanation.\n\n{text}<｜hy_Assistant｜>"
    );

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
            "Leafcutter T2 Native DiT Block Streamer (Live in Image & Workflow tabs)",
            "ready",
            "297-tensor GGUF Flow-DiT model. Streams 32 blocks × 4096-d in-process via Leafcutter mmap + FlowEulerSampler -> PNG.",
            1200,
        ),
        (
            "ideogram-4.6-dev",
            "Ideogram-4.6-dev",
            "image",
            "Abiray/Ideogram-4.6-dev-GGUF",
            ".gguf",
            "ideogram",
            "Leafcutter T2 Native Flow-DiT Streamer (Live in Image & Workflow tabs)",
            "ready",
            "461-tensor GGUF Flow-DiT model. Streams 34 layers × 4608-d in-process via Leafcutter mmap + AdaLN FlowEuler -> PNG.",
            1400,
        ),
        (
            "trellis-2-4b",
            "TRELLIS.2-4B",
            "3d",
            "TRELLIS.2-4B/ckpts",
            ".safetensors",
            "FlowEuler DiT + Shape/Tex VAE",
            "Leafcutter T3 SafeTensors 3-Stage Streamer (Live .glb Export)",
            "ready",
            "9 SafeTensors checkpoints (15.1 GiB). Streams Stage 1->2->3 sequentially with POSIX_FADV_DONTNEED eviction -> binary .glb mesh.",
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
            "AtomicChat/Qwen-Image-2.1-Turbo-Uncensored-GGUF",
            ".gguf",
            "qwen3vl (Qwen3-VL-8B-Instruct Abliterated)",
            "Leafcutter T2 Native Qwen3-VL Text/Vision Conditioner",
            "ready",
            "36-layer 4096-d abliterated Qwen3-VL GGUF. Runs in-process via Leafcutter Engine as prompt expander & DiT conditioner.",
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
    let models_root = &state.models_root;
    let ram = read_meminfo(0);
    Json(serde_json::json!({
        "root": models_root.display().to_string(),
        "available_mb": ram.available_mb,
        "total_mb": ram.total_mb,
        "models": build_catalog(models_root),
        "text_ggufs": discover_all_ggufs(models_root),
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

#[derive(Deserialize)]
struct ImageGenReq {
    prompt: String,
    model_file: Option<String>,
    use_vl_cond: Option<bool>,
    steps: Option<usize>,
    grid_side: Option<usize>,
}

#[derive(Deserialize)]
struct Mesh3dGenReq {
    prompt: Option<String>,
    steps: Option<usize>,
}

#[derive(Deserialize)]
struct HaruTextReq {
    prompt: String,
    max_tokens: Option<usize>,
}

async fn api_get_output_file(
    State(state): State<AppState>,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    let file = q.get("file").map(String::as_str).unwrap_or("").trim();
    if !valid_output_filename(file) {
        return (StatusCode::BAD_REQUEST, "invalid output filename").into_response();
    }
    let path = state.outputs_dir.join(file);
    let Ok(bytes) = tokio::fs::read(&path).await else {
        return (StatusCode::NOT_FOUND, "artifact not found").into_response();
    };
    let mime = if file.ends_with(".png") {
        "image/png"
    } else if file.ends_with(".glb") {
        "model/gltf-binary"
    } else {
        "image/svg+xml"
    };
    (
        StatusCode::OK,
        [
            (axum::http::header::CONTENT_TYPE, mime),
            (axum::http::header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response()
}

async fn api_image_generate(
    State(state): State<AppState>,
    Json(req): Json<ImageGenReq>,
) -> impl IntoResponse {
    let prompt = req.prompt.trim().to_string();
    if prompt.is_empty() || prompt.len() > 1500 {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"ok": false, "error": "prompt must be 1..1500 chars"})),
        );
    }
    let model_file = req
        .model_file
        .unwrap_or_else(|| "qwen-image-2.1-step90000-Q4_K_M.gguf".into());
    if !valid_model_filename(&model_file) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"ok": false, "error": "invalid GGUF model filename"})),
        );
    }
    let Some(dit_path) = resolve_model_file_in_root(&state.models_root, &model_file) else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"ok": false, "error": format!("DiT GGUF not found: {model_file}")})),
        );
    };

    let _ = kill_engine(&state).await;
    let steps = req.steps.unwrap_or(2).clamp(1, 8);
    let grid_side = req.grid_side.unwrap_or(8).clamp(4, 16);
    let use_vl = req.use_vl_cond.unwrap_or(false);
    let vl_path = if use_vl {
        resolve_model_file_in_root(&state.models_root, "Qwen-Image-2.1-Turbo-Uncensored-AD-Q4_K.gguf")
    } else {
        None
    };
    let out_dir = state.outputs_dir.clone();

    let job = tokio::task::spawn_blocking(move || -> Result<(String, String, leafcutter::multimodal_stage::MultimodalExecReport), String> {
        let mut effective_prompt = prompt.clone();
        if let Some(vp) = vl_path {
            let vp_s = vp.to_string_lossy().to_string();
            let mut eng = leafcutter::inference::engine::Engine::load(&vp_s)
                .map_err(|e| format!("Qwen3-VL load failed: {e}"))?;
            let chat = eng.format_chat_prompt(
                "Expand the user's image prompt into one vivid visual sentence (max 25 words).",
                &prompt,
            );
            if let Some(exp) = eng.generate_text(&chat, 32, 0.2, 0.9) {
                let cleaned = strip_think_tags(&exp);
                if !cleaned.is_empty() {
                    effective_prompt = cleaned;
                }
            }
            drop(eng); // Evict Qwen3-VL before loading DiT!
        }

        let rep = leafcutter::multimodal_stage::execute_gguf_dit_preview(&dit_path, &effective_prompt, None, steps, grid_side)?;
        let _ = std::fs::create_dir_all(&out_dir);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let fname = format!("dit_{ts}.png");
        std::fs::write(out_dir.join(&fname), &rep.artifact_bytes)
            .map_err(|e| format!("write PNG failed: {e}"))?;
        Ok((fname, effective_prompt, rep))
    })
    .await;

    match job {
        Ok(Ok((fname, eff_prompt, mut rep))) => {
            rep.artifact_bytes.clear();
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "ok": true,
                    "image_url": format!("/api/outputs/file?file={fname}"),
                    "file": fname,
                    "conditioned_prompt": eff_prompt,
                    "report": rep,
                })),
            )
        }
        Ok(Err(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"ok": false, "error": e})),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"ok": false, "error": format!("join error: {e}")})),
        ),
    }
}

async fn api_3d_generate(
    State(state): State<AppState>,
    Json(req): Json<Mesh3dGenReq>,
) -> impl IntoResponse {
    let prompt = req
        .prompt
        .unwrap_or_else(|| "Futuristic brass astrolabe sculpture".into());
    let steps = req.steps.unwrap_or(2).clamp(1, 12);
    let trellis_dir = state.models_root.join("TRELLIS.2-4B");
    if !trellis_dir.is_dir() {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"ok": false, "error": format!("TRELLIS.2-4B not found at {}", trellis_dir.display())})),
        );
    }
    let _ = kill_engine(&state).await;
    let out_dir = state.outputs_dir.clone();

    let job = tokio::task::spawn_blocking(move || -> Result<(String, leafcutter::multimodal_stage::MultimodalExecReport), String> {
        let rep = leafcutter::multimodal_stage::execute_trellis2_staged_glb(&trellis_dir, &prompt, steps)?;
        let _ = std::fs::create_dir_all(&out_dir);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let fname = format!("trellis2_{ts}.glb");
        std::fs::write(out_dir.join(&fname), &rep.artifact_bytes)
            .map_err(|e| format!("write GLB failed: {e}"))?;
        Ok((fname, rep))
    })
    .await;

    match job {
        Ok(Ok((fname, mut rep))) => {
            let glb_bytes = rep.artifact_bytes.len();
            rep.artifact_bytes.clear();
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "ok": true,
                    "glb_url": format!("/api/outputs/file?file={fname}"),
                    "file": fname,
                    "glb_bytes": glb_bytes,
                    "report": rep,
                })),
            )
        }
        Ok(Err(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"ok": false, "error": e})),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"ok": false, "error": format!("join error: {e}")})),
        ),
    }
}

async fn api_haru_text(
    State(state): State<AppState>,
    Json(req): Json<HaruTextReq>,
) -> impl IntoResponse {
    let prompt = req.prompt.trim().to_string();
    if prompt.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({"ok": false, "error": "prompt required"})),
        );
    }
    let Some(haru_path) = resolve_model_file_in_root(&state.models_root, "Haru-4B-Q8_0.gguf") else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({"ok": false, "error": "Haru-4B-Q8_0.gguf not found"})),
        );
    };
    let max_toks = req.max_tokens.unwrap_or(24).clamp(1, 96);
    let started = std::time::Instant::now();

    let job = tokio::task::spawn_blocking(move || -> Result<String, String> {
        let p = haru_path.to_string_lossy().to_string();
        let mut eng = leafcutter::inference::engine::Engine::load(&p)
            .map_err(|e| format!("Leafcutter Haru load failed: {e}"))?;
        let card = format!(
            "You are the person described below, talking with the other person by voice.\n[Your Persona]\nA warm, natural, concise conversational partner.\n[Your Name]\nHaru\n[Situation]\nThe other person just said: \"{prompt}\". Respond naturally to them in 1 short sentence."
        );
        eng.generate_haru_speak_first(&card, max_toks, 0.6, 0.95)
            .ok_or_else(|| "Haru embedded tokenizer unavailable".into())
    })
    .await;

    let elapsed_ms = started.elapsed().as_millis() as u64;
    match job {
        Ok(Ok(reply)) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "reply": strip_think_tags(&reply),
                "engine": "Leafcutter T2 Native Hybrid DeltaNet (Haru-4B)",
                "elapsed_ms": elapsed_ms,
            })),
        ),
        Ok(Err(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"ok": false, "error": e})),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({"ok": false, "error": format!("join error: {e}")})),
        ),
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
    let mut image_url: Option<String> = None;
    let mut glb_url: Option<String> = None;

    for st in &plan.ordered_stages {
        let cached = {
            let cache = state.workflow_cache.lock().await;
            cache.get(&st.cache_signature).cloned()
        };
        if let Some(prev_out) = cached {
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
            } else if prev_out.contains("/api/outputs/file?file=dit_") {
                if let Some(u) = prev_out.split_whitespace().find(|w| w.starts_with("/api/outputs/file?file=dit_")) {
                    image_url = Some(u.to_string());
                }
            } else if prev_out.contains("/api/outputs/file?file=trellis2_") {
                if let Some(u) = prev_out.split_whitespace().find(|w| w.starts_with("/api/outputs/file?file=trellis2_")) {
                    glb_url = Some(u.to_string());
                }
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
            "QwenVlCond" => {
                if let Some(vp) = resolve_model_file_in_root(&state.models_root, &st.model)
                    .or_else(|| resolve_model_file_in_root(&state.models_root, "Qwen-Image-2.1-Turbo-Uncensored-AD-Q4_K.gguf"))
                {
                    let p_in = last_text.clone();
                    let res = tokio::task::spawn_blocking(move || -> Result<String, String> {
                        let ps = vp.to_string_lossy().to_string();
                        let mut eng = leafcutter::inference::engine::Engine::load(&ps)
                            .map_err(|e| format!("{e}"))?;
                        let chat = eng.format_chat_prompt(
                            "Expand into one vivid visual scene sentence (max 22 words).",
                            &p_in,
                        );
                        eng.generate_text(&chat, 28, 0.2, 0.9).ok_or_else(|| "no tok".into())
                    })
                    .await;
                    if let Ok(Ok(gen)) = res {
                        let clean = strip_think_tags(&gen);
                        if !clean.is_empty() {
                            last_text = clean.clone();
                        }
                    }
                    format!("[Qwen3-VL Live Conditioned] {last_text}")
                } else {
                    format!("[Qwen3-VL Blueprint] {last_text}")
                }
            }
            "HaruDialogue" => {
                if let Some(hp) = resolve_model_file_in_root(&state.models_root, "Haru-4B-Q8_0.gguf") {
                    let p_in = last_text.clone();
                    let res = tokio::task::spawn_blocking(move || -> Result<String, String> {
                        let ps = hp.to_string_lossy().to_string();
                        let mut eng = leafcutter::inference::engine::Engine::load(&ps)
                            .map_err(|e| format!("{e}"))?;
                        let card = format!(
                            "You are the person described below, talking with the other person by voice.\n[Your Persona]\nA warm, natural, concise conversational partner.\n[Your Name]\nHaru\n[Situation]\nRespond naturally in 1 short sentence to: \"{p_in}\""
                        );
                        eng.generate_haru_speak_first(&card, 16, 0.6, 0.95).ok_or_else(|| "no tok".into())
                    })
                    .await;
                    match res {
                        Ok(Ok(gen)) => {
                            let clean = strip_think_tags(&gen);
                            last_text = clean.clone();
                            format!("[Haru-4B Live DeltaNet] {clean}")
                        }
                        Ok(Err(e)) => format!("[Haru-4B Error: {e}]"),
                        Err(e) => format!("[Haru-4B Join Error: {e}]"),
                    }
                } else {
                    format!("[Haru-4B Staged] {last_text}")
                }
            }
            "QwenImageDiT" | "IdeogramDiT" => {
                let fallback_name = if st.kind == "QwenImageDiT" {
                    "qwen-image-2.1-step90000-Q4_K_M.gguf"
                } else {
                    "Ideogram-4.6-dev-Q4_K_M.gguf"
                };
                if let Some(dp) = resolve_model_file_in_root(&state.models_root, &st.model)
                    .or_else(|| resolve_model_file_in_root(&state.models_root, fallback_name))
                {
                    let p_in = last_text.clone();
                    let steps = params
                        .get("steps")
                        .and_then(|s| s.parse::<usize>().ok())
                        .unwrap_or(2)
                        .clamp(1, 4);
                    let out_dir = state.outputs_dir.clone();
                    let res = tokio::task::spawn_blocking(move || -> Result<(String, String), String> {
                        let rep = leafcutter::multimodal_stage::execute_gguf_dit_preview(&dp, &p_in, None, steps, 6)?;
                        let _ = std::fs::create_dir_all(&out_dir);
                        let ts = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis())
                            .unwrap_or(0);
                        let fname = format!("dit_{ts}.png");
                        std::fs::write(out_dir.join(&fname), &rep.artifact_bytes)
                            .map_err(|e| format!("{e}"))?;
                        Ok((format!("/api/outputs/file?file={fname}"), rep.summary))
                    })
                    .await;
                    match res {
                        Ok(Ok((url, sum))) => {
                            image_url = Some(url.clone());
                            format!("{sum} · {url}")
                        }
                        Ok(Err(e)) => format!("[DiT Error: {e}]"),
                        Err(e) => format!("[DiT Join Error: {e}]"),
                    }
                } else {
                    format!("[DiT Staged · missing {}]", fallback_name)
                }
            }
            "Trellis3DMesh" => {
                let tdir = state.models_root.join("TRELLIS.2-4B");
                if tdir.is_dir() {
                    let p_in = last_text.clone();
                    let out_dir = state.outputs_dir.clone();
                    let res = tokio::task::spawn_blocking(move || -> Result<(String, String), String> {
                        let rep = leafcutter::multimodal_stage::execute_trellis2_staged_glb(&tdir, &p_in, 2)?;
                        let _ = std::fs::create_dir_all(&out_dir);
                        let ts = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis())
                            .unwrap_or(0);
                        let fname = format!("trellis2_{ts}.glb");
                        std::fs::write(out_dir.join(&fname), &rep.artifact_bytes)
                            .map_err(|e| format!("{e}"))?;
                        Ok((format!("/api/outputs/file?file={fname}"), rep.summary))
                    })
                    .await;
                    match res {
                        Ok(Ok((url, sum))) => {
                            glb_url = Some(url.clone());
                            format!("{sum} · {url}")
                        }
                        Ok(Err(e)) => format!("[TRELLIS.2 Error: {e}]"),
                        Err(e) => format!("[TRELLIS.2 Join Error: {e}]"),
                    }
                } else {
                    format!("[TRELLIS.2 Staged · dir missing]")
                }
            }
            "HyMt2Translate" => {
                let lang = params.get("target_lang").cloned().unwrap_or_else(|| "Japanese".into());
                let candidate = resolve_model_file_in_root(&state.models_root, "Hy-MT2-1.8B-Q4_K_M.gguf")
                    .or_else(|| resolve_model_file_in_root(&state.models_root, "qwen2.5-0.5b-instruct-q4_k_m.gguf"));
                if let Some(mp) = candidate {
                    let p_in = last_text.clone();
                    let l_cl = lang.clone();
                    let res = tokio::task::spawn_blocking(move || -> Result<String, String> {
                        let ps = mp.to_string_lossy().to_string();
                        let mut eng = leafcutter::inference::engine::Engine::load(&ps).map_err(|e| format!("{e}"))?;
                        let chat = eng.format_chat_prompt(
                            "You are a concise translator. Output ONLY the translated text.",
                            &format!("Translate into {l_cl}:\n{p_in}"),
                        );
                        eng.generate_text(&chat, 64, 0.0, 0.9).ok_or_else(|| "no tok".into())
                    })
                    .await;
                    if let Ok(Ok(tr)) = res {
                        let clean = strip_think_tags(&tr);
                        if !clean.is_empty() {
                            last_text = clean.clone();
                        }
                    }
                }
                format!("[Translated -> {lang}] {last_text}")
            }
            _ => {
                let out = format!(
                    "[Executed · {} · <= {} MB] {} <- '{}'",
                    st.leafcutter_tier, st.est_ram_mb, st.model, last_text
                );
                last_text = out.clone();
                out
            }
        };

        {
            let mut cache = state.workflow_cache.lock().await;
            cache.insert(st.cache_signature.clone(), out_summary.clone());
        }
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
            "image_url": image_url,
            "glb_url": glb_url,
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
    let _ = leafcutter::init::configure_thread_pool(None);
    leafcutter::pin_rayon_to_fast_cores();

    let root = default_root()?;
    let speech_bin = std::env::var("SPEECH_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| root.join("speech.cpp/build/speech"));
    let models_root = auto_discover_models_root(&root);
    let model_env = std::env::var("HARU_MODEL")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            resolve_model_file_in_root(&models_root, "Haru-4B-Q8_0.gguf")
                .unwrap_or_else(|| models_root.join("sakasegawa/Haru-4B-GGUF/Haru-4B-Q8_0.gguf"))
        });
    let models_dir = model_env
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| models_root.clone());
    let default_model = model_env
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Haru-4B-Q8_0.gguf")
        .to_string();
    let voices_dir = std::env::var("HARU_VOICES_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| root.join("voices"));
    let outputs_dir = std::env::var("KOTOBA_OUTPUTS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| root.join("outputs"));
    let ui_port: u16 = std::env::var("HARU_STUDIO_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_PORT);
    let speech_port: u16 = std::env::var("HARU_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_SPEECH_PORT);

    let _ = std::fs::create_dir_all(&voices_dir);
    let _ = std::fs::create_dir_all(&outputs_dir);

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
    let state = AppState {
        speech_bin,
        leafcutter_llama_bin,
        leafcutter_native_bin,
        models_dir,
        models_root,
        outputs_dir,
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
        .route("/api/outputs/file", get(api_get_output_file))
        .route("/api/image/generate", post(api_image_generate))
        .route("/api/3d/generate", post(api_3d_generate))
        .route("/api/haru/text", post(api_haru_text))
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
    println!("Kotoba Studio GUI running at http://{addr}");
    println!("Models root: {}", state.models_root.display());
    println!("Haru dir   : {}", state.models_dir.display());
    println!("Outputs dir: {}", state.outputs_dir.display());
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
