#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Path as AxumPath, State},
    http::{header, StatusCode},
    response::{Html, Json, Response},
    routing::{get, post},
    Router,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use tao::{
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop},
    window::WindowBuilder,
};
use uuid::Uuid;
use wry::WebViewBuilder;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

static INDEX_HTML: &str = include_str!("../ui/index.html");

#[derive(Clone, Serialize, Deserialize)]
struct TaskInfo {
    task_id: String,
    original_name: String,
    result_filename: String,
    output_path: String,
    status: String,
    progress: u32,
    bitrate: String,
    cbr: bool,
    sample_rate: String,
    speed: String,
    duration: f64,
    error: Option<String>,
    download_url: String,
    stream_url: String,
}

#[derive(Clone)]
struct AppState {
    base_dir: PathBuf,
    uploads_dir: PathBuf,
    converted_dir: PathBuf,
    tasks: Arc<Mutex<HashMap<String, TaskInfo>>>,
}

#[derive(Serialize)]
struct UsbDrive {
    drive: String,
    path: String,
    free_gb: f64,
}

#[derive(Serialize)]
struct UploadItem {
    name: String,
    size: u64,
}

#[derive(Deserialize)]
struct ConvertLocalReq {
    upload_name: Option<String>,
    file_path: Option<String>,
    bitrate: Option<String>,
    cbr: Option<bool>,
    sample_rate: Option<String>,
    normalize: Option<bool>,
    safe_tags: Option<bool>,
}

#[derive(Deserialize)]
struct CopyUsbReq {
    task_id: String,
    drive: String,
}

fn resolve_base_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            if parent.join("bin").exists() || parent.join("uploads").exists() {
                return parent.to_path_buf();
            }
            // If running from target/release or target/debug
            if let Some(p2) = parent.parent().and_then(|p| p.parent()) {
                if p2.join("uploads").exists() || p2.join("Cargo.toml").exists() {
                    return p2.to_path_buf();
                }
            }
            return parent.to_path_buf();
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn resolve_binary(base_dir: &Path, name: &str) -> Option<PathBuf> {
    let exe = format!("{name}.exe");
    let local = base_dir.join("bin").join(&exe);
    if local.is_file() {
        return Some(local);
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let p = dir.join(&exe);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let fallbacks = [
        PathBuf::from(format!("C:/ffmpeg/bin/{exe}")),
        PathBuf::from(format!("G:/immich-app/server/{exe}")),
        PathBuf::from(format!("G:/CarMediaToMP3/bin/{exe}")),
    ];
    for c in fallbacks {
        if c.is_file() {
            return Some(c);
        }
    }
    None
}

fn sanitize_car_filename(name: &str) -> String {
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("car_track");
    let mut clean = String::with_capacity(stem.len());
    for ch in stem.chars() {
        if ch.is_ascii_alphanumeric() || ch == ' ' || ch == '.' || ch == '-' || ch == '_' {
            clean.push(ch);
        } else {
            clean.push('_');
        }
    }
    let collapsed: String = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_matches(|c| c == ' ' || c == '.' || c == '_');
    let final_name = if trimmed.is_empty() { "car_track" } else { trimmed };
    final_name.chars().take(60).collect()
}

fn get_media_duration(base_dir: &Path, input: &Path) -> f64 {
    let Some(ffprobe) = resolve_binary(base_dir, "ffprobe") else {
        return 0.0;
    };
    let mut cmd = Command::new(ffprobe);
    cmd.args([
        "-v",
        "error",
        "-show_entries",
        "format=duration",
        "-of",
        "default=noprint_wrappers=1:nokey=1",
    ])
    .arg(input)
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    if let Ok(out) = cmd.output() {
        if let Ok(s) = String::from_utf8(out.stdout) {
            return s.trim().parse::<f64>().unwrap_or(0.0);
        }
    }
    0.0
}

fn spawn_conversion(
    state: AppState,
    task_id: String,
    input_path: PathBuf,
    output_path: PathBuf,
    kbps: String,
    cbr: bool,
    sample_rate: String,
    normalize: bool,
    safe_tags: bool,
    delete_input: bool,
) {
    std::thread::spawn(move || {
        {
            let mut map = state.tasks.lock().unwrap();
            if let Some(t) = map.get_mut(&task_id) {
                t.status = "processing".into();
                t.progress = 5;
            }
        }

        let res: Result<(), String> = (|| {
            let ffmpeg = resolve_binary(&state.base_dir, "ffmpeg").ok_or_else(|| {
                "FFmpeg not found. Place ffmpeg.exe in bin/ next to CarMediaToMP3.exe.".to_string()
            })?;

            let duration = get_media_duration(&state.base_dir, &input_path);
            {
                let mut map = state.tasks.lock().unwrap();
                if let Some(t) = map.get_mut(&task_id) {
                    t.duration = duration;
                }
            }

            let mut cmd = Command::new(ffmpeg);
            cmd.args(["-hide_banner", "-loglevel", "error", "-nostats", "-y", "-i"])
                .arg(&input_path);

            if normalize {
                cmd.args(["-af", "dynaudnorm=f=150:g=15:m=10.0:p=0.95"]);
            }
            cmd.args(["-c:a", "libmp3lame"]);

            let kbps_num: u32 = kbps.parse().unwrap_or(128);
            if cbr {
                let br = format!("{kbps_num}k");
                let buf = format!("{}k", kbps_num * 2);
                cmd.args(["-b:a", &br, "-minrate", &br, "-maxrate", &br, "-bufsize", &buf]);
            } else {
                cmd.args(["-b:a", &format!("{kbps_num}k")]);
            }

            let ar = if sample_rate != "keep" && !sample_rate.is_empty() {
                sample_rate.as_str()
            } else {
                "44100"
            };
            cmd.args(["-ar", ar, "-ac", "2"]);

            if safe_tags {
                cmd.args(["-id3v2_version", "3", "-write_id3v1", "1"]);
            }

            cmd.args(["-vn", "-progress", "pipe:1"]).arg(&output_path);
            cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);

            let mut child = cmd.spawn().map_err(|e| format!("Failed to start FFmpeg: {e}"))?;

            // Drain stderr on a separate thread so the pipe never deadlocks
            let stderr_handle = child.stderr.take().map(|mut err| {
                std::thread::spawn(move || {
                    let mut buf = String::new();
                    let _ = err.read_to_string(&mut buf);
                    buf
                })
            });

            if let Some(stdout) = child.stdout.take() {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    if let Some((k, v)) = line.split_once('=') {
                        match k.trim() {
                            "out_time_us" => {
                                if let Ok(us) = v.trim().parse::<f64>() {
                                    if duration > 0.0 {
                                        let pct = ((us / 1_000_000.0 / duration) * 100.0)
                                            .clamp(5.0, 98.0) as u32;
                                        let mut map = state.tasks.lock().unwrap();
                                        if let Some(t) = map.get_mut(&task_id) {
                                            t.progress = pct;
                                        }
                                    }
                                }
                            }
                            "speed" => {
                                let mut map = state.tasks.lock().unwrap();
                                if let Some(t) = map.get_mut(&task_id) {
                                    t.speed = v.trim().to_string();
                                }
                            }
                            "progress" if v.trim() == "end" => {
                                let mut map = state.tasks.lock().unwrap();
                                if let Some(t) = map.get_mut(&task_id) {
                                    t.progress = 99;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }

            let status = child.wait().map_err(|e| format!("FFmpeg wait error: {e}"))?;
            let err_msg = stderr_handle
                .and_then(|h| h.join().ok())
                .unwrap_or_default();

            if !status.success() {
                return Err(format!(
                    "FFmpeg failed: {}",
                    err_msg.trim().chars().take(240).collect::<String>()
                ));
            }

            let meta = fs::metadata(&output_path)
                .map_err(|_| "Generated MP3 file missing".to_string())?;
            if meta.len() == 0 {
                return Err("Generated MP3 file is empty".to_string());
            }

            Ok(())
        })();

        if delete_input {
            let _ = fs::remove_file(&input_path);
        }

        let mut map = state.tasks.lock().unwrap();
        if let Some(t) = map.get_mut(&task_id) {
            match res {
                Ok(()) => {
                    t.status = "completed".into();
                    t.progress = 100;
                }
                Err(e) => {
                    t.status = "failed".into();
                    t.error = Some(e);
                }
            }
        }
    });
}

#[cfg(windows)]
fn list_removable_drives() -> Vec<UsbDrive> {
    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives,
    };
    let mut drives = Vec::new();
    unsafe {
        let mut bitmask = GetLogicalDrives();
        for i in 0..26u8 {
            if bitmask & 1 != 0 {
                let letter = (b'A' + i) as char;
                let root_str = format!("{letter}:\\");
                let wide: Vec<u16> = root_str.encode_utf16().chain(std::iter::once(0)).collect();
                if GetDriveTypeW(wide.as_ptr()) == 2 {
                    let mut free_avail: u64 = 0;
                    let _ = GetDiskFreeSpaceExW(
                        wide.as_ptr(),
                        &mut free_avail,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    let free_gb = ((free_avail as f64 / (1024.0 * 1024.0 * 1024.0)) * 100.0).round() / 100.0;
                    drives.push(UsbDrive {
                        drive: format!("{letter}:"),
                        path: root_str,
                        free_gb,
                    });
                }
            }
            bitmask >>= 1;
        }
    }
    drives
}

#[cfg(not(windows))]
fn list_removable_drives() -> Vec<UsbDrive> {
    Vec::new()
}

async fn serve_index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn api_usb_drives() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "drives": list_removable_drives() }))
}

async fn api_uploads(State(state): State<AppState>) -> Json<serde_json::Value> {
    let mut files = Vec::new();
    if let Ok(entries) = fs::read_dir(&state.uploads_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    if !name.contains("_in.") && !name.starts_with('.') {
                        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                        files.push(UploadItem {
                            name: name.to_string(),
                            size,
                        });
                    }
                }
            }
        }
    }
    files.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Json(serde_json::json!({ "files": files }))
}

async fn api_convert(
    State(state): State<AppState>,
    mut multipart: Multipart,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let task_id = Uuid::new_v4().to_string();
    let mut saved_input: Option<PathBuf> = None;
    let mut original_name = String::from("media_file");
    let mut bitrate = String::from("128");
    let mut cbr = true;
    let mut sample_rate = String::from("44100");
    let mut normalize = true;
    let mut safe_tags = true;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?
    {
        let name = field.name().unwrap_or("").to_string();
        if name == "file" {
            original_name = field.file_name().unwrap_or("media_file").to_string();
            let ext = Path::new(&original_name)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("bin");
            let temp_path = state.uploads_dir.join(format!("{task_id}_in.{ext}"));
            let data = field
                .bytes()
                .await
                .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
            fs::write(&temp_path, &data)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            saved_input = Some(temp_path);
        } else if let Ok(txt) = field.text().await {
            match name.as_str() {
                "bitrate" => {
                    let digits: String = txt.chars().filter(|c| c.is_ascii_digit()).collect();
                    if !digits.is_empty() {
                        bitrate = digits;
                    }
                }
                "cbr" => cbr = txt == "true" || txt == "1",
                "sample_rate" => sample_rate = txt,
                "normalize" => normalize = txt == "true" || txt == "1",
                "safe_tags" => safe_tags = txt == "true" || txt == "1",
                _ => {}
            }
        }
    }

    let input_path = saved_input.ok_or((StatusCode::BAD_REQUEST, "Missing file".to_string()))?;
    let safe_stem = sanitize_car_filename(&original_name);
    let out_filename = format!("{safe_stem}_{bitrate}k.mp3");
    let output_path = state.converted_dir.join(format!("{task_id}_{out_filename}"));

    {
        let mut map = state.tasks.lock().unwrap();
        map.insert(
            task_id.clone(),
            TaskInfo {
                task_id: task_id.clone(),
                original_name: original_name.clone(),
                result_filename: out_filename,
                output_path: output_path.to_string_lossy().to_string(),
                status: "queued".into(),
                progress: 0,
                bitrate: format!("{bitrate}k"),
                cbr,
                sample_rate: sample_rate.clone(),
                speed: "--".into(),
                duration: 0.0,
                error: None,
                download_url: format!("/api/download/{task_id}"),
                stream_url: format!("/api/audio/{task_id}"),
            },
        );
    }

    spawn_conversion(
        state,
        task_id.clone(),
        input_path,
        output_path,
        bitrate,
        cbr,
        sample_rate,
        normalize,
        safe_tags,
        true,
    );

    Ok(Json(serde_json::json!({ "success": true, "task_id": task_id })))
}

async fn api_convert_local(
    State(state): State<AppState>,
    Json(payload): Json<ConvertLocalReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let local_path = if let Some(uname) = payload.upload_name {
        let clean_name = Path::new(&uname)
            .file_name()
            .ok_or((StatusCode::BAD_REQUEST, "Invalid upload_name".to_string()))?;
        state.uploads_dir.join(clean_name)
    } else if let Some(fpath) = payload.file_path {
        PathBuf::from(fpath.trim())
    } else {
        return Err((StatusCode::BAD_REQUEST, "Missing file".to_string()));
    };

    if !local_path.is_file() {
        return Err((StatusCode::NOT_FOUND, "File not found".to_string()));
    }

    let task_id = Uuid::new_v4().to_string();
    let original_name = local_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("track")
        .to_string();
    let bitrate: String = payload
        .bitrate
        .unwrap_or_else(|| "128".into())
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect();
    let bitrate = if bitrate.is_empty() { "128".into() } else { bitrate };
    let cbr = payload.cbr.unwrap_or(true);
    let sample_rate = payload.sample_rate.unwrap_or_else(|| "44100".into());
    let normalize = payload.normalize.unwrap_or(true);
    let safe_tags = payload.safe_tags.unwrap_or(true);

    let safe_stem = sanitize_car_filename(&original_name);
    let out_filename = format!("{safe_stem}_{bitrate}k.mp3");
    let output_path = state.converted_dir.join(format!("{task_id}_{out_filename}"));

    {
        let mut map = state.tasks.lock().unwrap();
        map.insert(
            task_id.clone(),
            TaskInfo {
                task_id: task_id.clone(),
                original_name,
                result_filename: out_filename,
                output_path: output_path.to_string_lossy().to_string(),
                status: "queued".into(),
                progress: 0,
                bitrate: format!("{bitrate}k"),
                cbr,
                sample_rate: sample_rate.clone(),
                speed: "--".into(),
                duration: 0.0,
                error: None,
                download_url: format!("/api/download/{task_id}"),
                stream_url: format!("/api/audio/{task_id}"),
            },
        );
    }

    spawn_conversion(
        state,
        task_id.clone(),
        local_path,
        output_path,
        bitrate,
        cbr,
        sample_rate,
        normalize,
        safe_tags,
        false,
    );

    Ok(Json(serde_json::json!({ "success": true, "task_id": task_id })))
}

async fn api_status(
    State(state): State<AppState>,
    AxumPath(task_id): AxumPath<String>,
) -> Result<Json<TaskInfo>, StatusCode> {
    let map = state.tasks.lock().unwrap();
    map.get(&task_id).cloned().map(Json).ok_or(StatusCode::NOT_FOUND)
}

async fn api_serve_audio(
    State(state): State<AppState>,
    AxumPath(task_id): AxumPath<String>,
    attachment: bool,
) -> Result<Response, StatusCode> {
    let (path, filename) = {
        let map = state.tasks.lock().unwrap();
        let t = map.get(&task_id).ok_or(StatusCode::NOT_FOUND)?;
        (PathBuf::from(&t.output_path), t.result_filename.clone())
    };
    let bytes = fs::read(&path).map_err(|_| StatusCode::NOT_FOUND)?;
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "audio/mpeg");
    if attachment {
        builder = builder.header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{filename}\""),
        );
    }
    Ok(builder.body(Body::from(bytes)).unwrap())
}

async fn api_download(state: State<AppState>, id: AxumPath<String>) -> Result<Response, StatusCode> {
    api_serve_audio(state, id, true).await
}

async fn api_audio(state: State<AppState>, id: AxumPath<String>) -> Result<Response, StatusCode> {
    api_serve_audio(state, id, false).await
}

async fn api_copy_usb(
    State(state): State<AppState>,
    Json(payload): Json<CopyUsbReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let (src, filename) = {
        let map = state.tasks.lock().unwrap();
        let t = map
            .get(&payload.task_id)
            .ok_or((StatusCode::NOT_FOUND, "Task not found".to_string()))?;
        (PathBuf::from(&t.output_path), t.result_filename.clone())
    };
    let drive = format!("{}\\", payload.drive.trim_end_matches(['\\', '/']));
    let dest_dir = PathBuf::from(&drive);
    if !dest_dir.exists() {
        return Err((StatusCode::BAD_REQUEST, "USB drive not found".to_string()));
    }
    let dest_file = dest_dir.join(filename);
    fs::copy(&src, &dest_file).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(serde_json::json!({ "success": true, "dest_path": dest_file })))
}

async fn api_batch_zip(
    State(state): State<AppState>,
    Json(task_ids): Json<Vec<String>>,
) -> Result<Response, StatusCode> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let zip_name = format!("Car_Playlist_{ts}.zip");
    let zip_path = state.converted_dir.join(&zip_name);

    {
        let file = fs::File::create(&zip_path).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let map = state.tasks.lock().unwrap();
        for tid in task_ids {
            if let Some(t) = map.get(&tid) {
                if t.status == "completed" {
                    if let Ok(data) = fs::read(&t.output_path) {
                        let _ = zip.start_file(&t.result_filename, options);
                        let _ = zip.write_all(&data);
                    }
                }
            }
        }
        let _ = zip.finish();
    }

    let bytes = fs::read(&zip_path).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/zip")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{zip_name}\""),
        )
        .body(Body::from(bytes))
        .unwrap())
}

fn load_window_icon() -> Option<tao::window::Icon> {
    let size = 32u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let c = size as f32 / 2.0;
    let r_outer = size as f32 * 0.44;
    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 + 0.5 - c) / r_outer;
            let dy = (y as f32 + 0.5 - c) / r_outer;
            let d = (dx * dx + dy * dy).sqrt();
            let idx = ((y * size + x) * 4) as usize;
            if d <= 1.0 {
                let t = (x + y) as f32 / (2.0 * size as f32);
                let mut r = (56.0 + (99.0 - 56.0) * (1.0 - t)) as u8;
                let mut g = (189.0 + (102.0 - 189.0) * (1.0 - t)) as u8;
                let mut b = (248.0 + (241.0 - 248.0) * (1.0 - t)) as u8;
                let a = if d < 0.92 {
                    255
                } else {
                    (255.0 * ((1.0 - d) / 0.08).max(0.0)) as u8
                };
                let px = (x as f32 + 0.5 - c) / size as f32;
                let py = (y as f32 + 0.5 - c) / size as f32;
                if (-0.16..=0.22).contains(&px) && py.abs() <= (0.22 - px) * 0.62 {
                    r = 255;
                    g = 255;
                    b = 255;
                }
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = a;
            }
        }
    }
    tao::window::Icon::from_rgba(rgba, size, size).ok()
}

fn main() {
    let base_dir = resolve_base_dir();
    let uploads_dir = base_dir.join("uploads");
    let converted_dir = base_dir.join("converted");
    let _ = fs::create_dir_all(&uploads_dir);
    let _ = fs::create_dir_all(&converted_dir);

    let state = AppState {
        base_dir,
        uploads_dir,
        converted_dir,
        tasks: Arc::new(Mutex::new(HashMap::new())),
    };

    let (tx, rx) = std::sync::mpsc::channel::<u16>();

    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        rt.block_on(async move {
            let app = Router::new()
                .route("/", get(serve_index))
                .route("/api/usb-drives", get(api_usb_drives))
                .route("/api/uploads", get(api_uploads))
                .route("/api/convert", post(api_convert))
                .route("/api/convert-local", post(api_convert_local))
                .route("/api/status/:task_id", get(api_status))
                .route("/api/download/:task_id", get(api_download))
                .route("/api/audio/:task_id", get(api_audio))
                .route("/api/copy-to-usb", post(api_copy_usb))
                .route("/api/batch-zip", post(api_batch_zip))
                .layer(DefaultBodyLimit::max(2 * 1024 * 1024 * 1024))
                .with_state(state);

            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind local port");
            let port = listener.local_addr().unwrap().port();
            let _ = tx.send(port);
            let _ = axum::serve(listener, app).await;
        });
    });

    let port = rx.recv().expect("server port");
    let url = format!("http://127.0.0.1:{port}/");

    let event_loop = EventLoop::new();
    let mut wb = WindowBuilder::new()
        .with_title("CarTunes")
        .with_inner_size(tao::dpi::LogicalSize::new(960.0, 680.0))
        .with_min_inner_size(tao::dpi::LogicalSize::new(620.0, 480.0));
    if let Some(icon) = load_window_icon() {
        wb = wb.with_window_icon(Some(icon));
    }
    let window = wb.build(&event_loop).expect("create window");

    let _webview = WebViewBuilder::new()
        .with_url(&url)
        .build(&window)
        .expect("create webview");

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            *control_flow = ControlFlow::Exit;
        }
    });
}
