# CarTunes 🚗🎵

A native **Rust + WebView2** Windows desktop application that converts any audio or video file into 100% car-stereo-compatible MP3s (`128 kbps CBR`, `44.1 kHz`, `ID3v2.3`, FAT32-safe filenames) with a **Liquid Glass** Dark/Light UI.

## Features

- **Native Windows Desktop App:** Built in Rust (`tao` + `wry` + `axum` + `tokio`) with embedded WebView2 UI and zero console window (`windows_subsystem = "windows"`).
- **Liquid Glass Dark & Light UI:** Translucent glassmorphic controls with icon + tooltip ergonomics.
- **Car Audio Compatibility:**
  - Constant Bitrate (CBR) encoding via LAME (`libmp3lame`) to prevent track-skipping and duration glitches on older car head units.
  - Standard `44.1 kHz` CD sample rate & Stereo `2.0` downmix.
  - Dynamic cabin volume leveling (`dynaudnorm`).
  - `ID3v2.3` + `ID3v1` tags and ASCII-safe filenames (`<= 60` chars) for FAT32 USB drives.
- **USB Pendrive Detection & 1-Click Copy:** Automatically detects removable USB drives on Windows and copies converted MP3s directly.
- **`uploads/` Folder Watcher & Batch ZIP:** Drop files into `uploads/` or drag-and-drop into the window, then convert individually or export a batch `.zip`.

## Build from Source

1. Install Rust (`cargo` / `rustc`).
2. Place `ffmpeg.exe` and `ffprobe.exe` in `bin/` (or ensure `ffmpeg` is on `PATH`).
3. Build release binary:
   ```powershell
   cargo build --release
   ```
4. Output binary: `target/release/CarTunes.exe`
