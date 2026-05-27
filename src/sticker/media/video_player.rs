use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use egui::ColorImage;
use ffmpeg_sidecar::command::{ffmpeg_is_installed, FfmpegCommand};
use ffmpeg_sidecar::download::auto_download;
use ffmpeg_sidecar::ffprobe::{ffprobe_is_installed, ffprobe_path};
use image::RgbaImage;

use super::DecodedMedia;

static PREFETCH_STARTED: AtomicBool = AtomicBool::new(false);

#[derive(Clone)]
pub struct VideoPlayer {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for VideoPlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoPlayer").finish_non_exhaustive()
    }
}

struct Inner {
    state: Mutex<PlayerState>,
    cmd_tx: mpsc::Sender<WorkerCmd>,
}

struct PlayerState {
    width: u32,
    height: u32,
    duration: Duration,
    current_pts: Duration,
    paused: bool,
    muted: bool,
    volume: f32,
    playback_rate: f32,
    ready: bool,
    failed: bool,
    loop_enabled: bool,
    frame_version: u64,
    latest_frame: Option<RgbaImage>,
    latest_color: Option<ColorImage>,
}

enum WorkerCmd {
    TogglePaused,
    ToggleMute,
    SetVolume(f32),
    SetVolumeNoSync(f32),
    SetPlaybackRate(f32),
    SeekPreview(Duration),
    SeekCommit(Duration),
    FinishDrag,
    Stop,
}

struct FramePacket {
    pts: Duration,
    frame: RgbaImage,
}

struct DecoderRuntime {
    frame_rx: mpsc::Receiver<FramePacket>,
    stop_tx: mpsc::Sender<()>,
    join: thread::JoinHandle<()>,
}

enum AudioCmd {
    Start {
        path: PathBuf,
        pts: Duration,
        volume: f32,
        muted: bool,
        rate: f32,
        paused: bool,
    },
    SetVolume {
        volume: f32,
        muted: bool,
    },
    SetRate(f32),
    Pause,
    Play,
    Stop,
}

struct AudioRuntime {
    tx: mpsc::Sender<AudioCmd>,
    join: thread::JoinHandle<()>,
}

struct AudioProcess {
    ffmpeg: Child,
    ffplay: Child,
}

pub fn prefetch_ffmpeg_async() {
    if PREFETCH_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }

    thread::spawn(|| {
        let _ = ensure_ffmpeg_ready();
    });
}

pub fn open_video(path: &Path) -> io::Result<DecodedMedia> {
    ensure_ffmpeg_ready()?;

    let (width, height, duration) = probe_video_metadata(path)?;
    let path_buf = path.to_path_buf();

    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
    let inner = Arc::new(Inner {
        state: Mutex::new(PlayerState {
            width,
            height,
            duration,
            current_pts: Duration::ZERO,
            paused: true,
            muted: false,
            volume: 1.0,
            playback_rate: 1.0,
            ready: false,
            failed: false,
            loop_enabled: true,
            frame_version: 0,
            latest_frame: None,
            latest_color: None,
        }),
        cmd_tx,
    });

    spawn_worker(path_buf, inner.clone(), cmd_rx);

    Ok(DecodedMedia::Video(VideoPlayer { inner }))
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        if Arc::strong_count(&self.inner) == 1 {
            let _ = self.inner.cmd_tx.send(WorkerCmd::Stop);
        }
    }
}

impl VideoPlayer {
    pub fn width(&self) -> u32 {
        self.with_state(|s| s.width)
    }

    pub fn height(&self) -> u32 {
        self.with_state(|s| s.height)
    }

    pub fn duration(&self) -> Duration {
        self.with_state(|s| s.duration)
    }

    pub fn current_pts(&self) -> Duration {
        self.with_state(|s| s.current_pts)
    }

    pub fn is_paused(&self) -> bool {
        self.with_state(|s| s.paused)
    }

    pub fn toggle_paused(&self) {
        let _ = self.inner.cmd_tx.send(WorkerCmd::TogglePaused);
    }

    pub fn is_muted(&self) -> bool {
        self.with_state(|s| s.muted)
    }

    pub fn toggle_mute(&self) {
        let _ = self.inner.cmd_tx.send(WorkerCmd::ToggleMute);
    }

    pub fn volume(&self) -> f32 {
        self.with_state(|s| s.volume)
    }

    pub fn set_volume(&self, vol: f32) {
        let _ = self.inner.cmd_tx.send(WorkerCmd::SetVolume(vol));
    }

    pub fn set_volume_no_sync(&self, vol: f32) {
        let _ = self.inner.cmd_tx.send(WorkerCmd::SetVolumeNoSync(vol));
    }

    pub fn playback_rate(&self) -> f32 {
        self.with_state(|s| s.playback_rate)
    }

    pub fn set_playback_rate(&self, rate: f32) {
        let _ = self.inner.cmd_tx.send(WorkerCmd::SetPlaybackRate(rate));
    }

    pub fn is_ready(&self) -> bool {
        self.with_state(|s| s.ready)
    }

    pub fn has_failed(&self) -> bool {
        self.with_state(|s| s.failed)
    }

    pub fn seek_drag_preview(&self, target: Duration) {
        let _ = self.inner.cmd_tx.send(WorkerCmd::SeekPreview(target));
    }

    pub fn seek_drag_end(&self, target: Duration) {
        let _ = self.inner.cmd_tx.send(WorkerCmd::SeekCommit(target));
    }

    pub fn finish_drag(&self) {
        let _ = self.inner.cmd_tx.send(WorkerCmd::FinishDrag);
    }

    pub fn take_latest_frame_after(&self, version: u64) -> Option<(u64, RgbaImage)> {
        self.with_state(|s| {
            if s.frame_version > version {
                s.latest_frame.clone().map(|img| (s.frame_version, img))
            } else {
                None
            }
        })
    }

    pub fn take_latest_color_image_after(&self, version: u64) -> Option<(u64, ColorImage)> {
        self.with_state(|s| {
            if s.frame_version > version {
                s.latest_color.clone().map(|img| (s.frame_version, img))
            } else {
                None
            }
        })
    }

    fn with_state<T>(&self, f: impl FnOnce(&PlayerState) -> T) -> T {
        match self.inner.state.lock() {
            Ok(state) => f(&state),
            Err(poisoned) => f(&poisoned.into_inner()),
        }
    }
}

fn spawn_worker(path: PathBuf, inner: Arc<Inner>, cmd_rx: mpsc::Receiver<WorkerCmd>) {
    thread::spawn(move || {
        let mut decoder: Option<DecoderRuntime> = None;
        let mut audio = start_audio_runtime();
        let mut seek_dragging = false;

        if let Ok(Some(frame)) = decode_frame_at(&path, Duration::ZERO) {
            set_latest_frame(&inner, frame, Duration::ZERO);
            with_state_mut(&inner, |s| {
                s.ready = true;
                s.failed = false;
            });
        }

        loop {
            let first_cmd = match cmd_rx.recv_timeout(Duration::from_millis(8)) {
                Ok(cmd) => Some(cmd),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    stop_decoder(&mut decoder);
                    stop_audio_runtime(&mut audio);
                    return;
                }
            };

            if let Some(cmd) = first_cmd
                && handle_worker_cmd(cmd, &path, &inner, &mut decoder, &mut audio, &mut seek_dragging)
            {
                return;
            }

            while let Ok(cmd) = cmd_rx.try_recv() {
                if handle_worker_cmd(cmd, &path, &inner, &mut decoder, &mut audio, &mut seek_dragging) {
                    return;
                }
            }

            let mut received_frame = false;
            if let Some(decoder_runtime) = decoder.as_mut() {
                while let Ok(pkt) = decoder_runtime.frame_rx.try_recv() {
                    received_frame = true;
                    let clamped_pts = clamp_to_duration(&inner, pkt.pts);
                    set_latest_frame(&inner, pkt.frame, clamped_pts);
                    with_state_mut(&inner, |s| {
                        s.current_pts = clamped_pts;
                        s.ready = true;
                        s.failed = false;
                    });
                }
            }

            let decoder_ended = decoder
                .as_ref()
                .map(|d| d.join.is_finished())
                .unwrap_or(false);

            if decoder_ended {
                stop_decoder(&mut decoder);
                let (paused, loop_enabled) = with_state_ref(&inner, |s| (s.paused, s.loop_enabled));
                if !paused && !seek_dragging && loop_enabled {
                    with_state_mut(&inner, |s| {
                        s.current_pts = Duration::ZERO;
                    });
                    restart_decode_and_audio(&path, &inner, &mut decoder, &mut audio);
                } else if !paused && !seek_dragging && !loop_enabled && !received_frame {
                    with_state_mut(&inner, |s| {
                        s.paused = true;
                    });
                    let _ = send_audio_cmd(&mut audio, AudioCmd::Pause);
                }
            }
        }
    });
}

fn handle_worker_cmd(
    cmd: WorkerCmd,
    path: &Path,
    inner: &Arc<Inner>,
    decoder: &mut Option<DecoderRuntime>,
    audio: &mut Option<AudioRuntime>,
    seek_dragging: &mut bool,
) -> bool {
    match cmd {
        WorkerCmd::TogglePaused => {
            let now_paused = with_state_ref(inner, |s| s.paused);
            if now_paused {
                with_state_mut(inner, |s| {
                    s.paused = false;
                });
                restart_decode_and_audio(path, inner, decoder, audio);
                let _ = send_audio_cmd(audio, AudioCmd::Play);
            } else {
                with_state_mut(inner, |s| {
                    s.paused = true;
                });
                stop_decoder(decoder);
                let _ = send_audio_cmd(audio, AudioCmd::Pause);
            }
        }
        WorkerCmd::ToggleMute => {
            let (volume, muted) = with_state_mut_ret(inner, |s| {
                s.muted = !s.muted;
                (s.volume, s.muted)
            });
            let _ = send_audio_cmd(audio, AudioCmd::SetVolume { volume, muted });
        }
        WorkerCmd::SetVolume(v) | WorkerCmd::SetVolumeNoSync(v) => {
            let (volume, muted) = with_state_mut_ret(inner, |s| {
                s.volume = v.clamp(0.0, 1.0);
                (s.volume, s.muted)
            });
            let _ = send_audio_cmd(audio, AudioCmd::SetVolume { volume, muted });
        }
        WorkerCmd::SetPlaybackRate(r) => {
            let rate = with_state_mut_ret(inner, |s| {
                s.playback_rate = r.clamp(0.5, 3.0);
                s.playback_rate
            });
            let _ = send_audio_cmd(audio, AudioCmd::SetRate(rate));
            let should_restart = with_state_ref(inner, |s| !s.paused && !*seek_dragging);
            if should_restart {
                restart_decode_and_audio(path, inner, decoder, audio);
            }
        }
        WorkerCmd::SeekPreview(target) => {
            if !*seek_dragging {
                *seek_dragging = true;
                stop_decoder(decoder);
                let _ = send_audio_cmd(audio, AudioCmd::Pause);
            }
            let target = clamp_to_duration(inner, target);
            with_state_mut(inner, |s| {
                s.current_pts = target;
            });
            match decode_frame_at(path, target) {
                Ok(Some(frame)) => {
                    set_latest_frame(inner, frame, target);
                    with_state_mut(inner, |s| {
                        s.ready = true;
                        s.failed = false;
                    });
                }
                Ok(None) => {}
                Err(_) => {
                    with_state_mut(inner, |s| {
                        s.failed = true;
                    });
                }
            }
        }
        WorkerCmd::SeekCommit(target) => {
            *seek_dragging = false;
            let target = clamp_to_duration(inner, target);
            with_state_mut(inner, |s| {
                s.current_pts = target;
            });
            let paused = with_state_ref(inner, |s| s.paused);
            if paused {
                match decode_frame_at(path, target) {
                    Ok(Some(frame)) => {
                        set_latest_frame(inner, frame, target);
                        with_state_mut(inner, |s| {
                            s.ready = true;
                            s.failed = false;
                        });
                    }
                    Ok(None) => {}
                    Err(_) => {
                        with_state_mut(inner, |s| {
                            s.failed = true;
                        });
                    }
                }
            } else {
                restart_decode_and_audio(path, inner, decoder, audio);
            }
        }
        WorkerCmd::FinishDrag => {
            if *seek_dragging {
                *seek_dragging = false;
                let paused = with_state_ref(inner, |s| s.paused);
                if !paused {
                    restart_decode_and_audio(path, inner, decoder, audio);
                }
            }
        }
        WorkerCmd::Stop => {
            stop_decoder(decoder);
            stop_audio_runtime(audio);
            return true;
        }
    }
    false
}

fn restart_decode_and_audio(
    path: &Path,
    inner: &Arc<Inner>,
    decoder: &mut Option<DecoderRuntime>,
    audio: &mut Option<AudioRuntime>,
) {
    let (pts, rate, volume, muted, paused) =
        with_state_ref(inner, |s| (s.current_pts, s.playback_rate, s.volume, s.muted, s.paused));

    stop_decoder(decoder);
    *decoder = start_decoder(path, pts, rate).ok();
    if decoder.is_none() {
        with_state_mut(inner, |s| {
            s.failed = true;
        });
    }

    let _ = send_audio_cmd(
        audio,
        AudioCmd::Start {
            path: path.to_path_buf(),
            pts,
            volume,
            muted,
            rate,
            paused,
        },
    );
}

fn start_decoder(path: &Path, start_pts: Duration, rate: f32) -> io::Result<DecoderRuntime> {
    let input = path_to_string(path)?;
    let (frame_tx, frame_rx) = mpsc::channel::<FramePacket>();
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let seek_arg = format!("{:.3}", start_pts.as_secs_f64().max(0.0));
    let speed = rate.clamp(0.5, 3.0);

    let join = thread::spawn(move || {
        let mut cmd = FfmpegCommand::new();
        cmd.hide_banner().realtime().seek(seek_arg).input(input).no_audio();
        if (speed - 1.0).abs() > 0.01 {
            let setpts = format!("setpts=PTS/{:.6}", speed as f64);
            cmd.filter(setpts);
        }
        cmd.format("rawvideo").pix_fmt("rgba").output("-");

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(_) => return,
        };
        let iter = match child.iter() {
            Ok(i) => i,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
        };

        for frame in iter.filter_frames() {
            if stop_rx.try_recv().is_ok() {
                break;
            }
            if let Some(img) = RgbaImage::from_raw(frame.width, frame.height, frame.data) {
                let pts = start_pts.saturating_add(Duration::from_secs_f64(frame.timestamp.max(0.0) as f64));
                if frame_tx.send(FramePacket { pts, frame: img }).is_err() {
                    break;
                }
            }
        }

        let _ = child.kill();
        let _ = child.wait();
    });

    Ok(DecoderRuntime {
        frame_rx,
        stop_tx,
        join,
    })
}

fn stop_decoder(decoder: &mut Option<DecoderRuntime>) {
    if let Some(runtime) = decoder.take() {
        let _ = runtime.stop_tx.send(());
        let _ = runtime.join.join();
    }
}

fn start_audio_runtime() -> Option<AudioRuntime> {
    let (tx, rx) = mpsc::channel::<AudioCmd>();
    let join = thread::spawn(move || {
        let mut child: Option<AudioProcess> = None;
        let mut last_start: Option<(PathBuf, Duration, f32, bool, f32, bool)> = None;
        // Track when playback started and at what rate, so we can compute the
        // accurate current audio position when we need to restart the process
        // (e.g. for volume / rate / mute changes).
        let mut play_began: Option<Instant> = None;
        let mut play_rate: f32 = 1.0;

        while let Ok(cmd) = rx.recv() {
            match cmd {
                AudioCmd::Start {
                    path,
                    pts,
                    volume,
                    muted,
                    rate,
                    paused,
                } => {
                    stop_audio_process(&mut child);
                    last_start = Some((path.clone(), pts, volume, muted, rate, paused));
                    if !paused {
                        child = spawn_audio_process(&path, pts, volume, muted, rate).ok();
                        play_began = Some(Instant::now());
                        play_rate = rate;
                    } else {
                        play_began = None;
                    }
                }
                AudioCmd::SetVolume { volume, muted } => {
                    if let Some((path, base_pts, _old_vol, _old_muted, rate, paused)) = last_start.clone() {
                        let current_pts = elapsed_pts(base_pts, &play_began, play_rate);
                        last_start = Some((path.clone(), current_pts, volume, muted, rate, paused));
                        if !paused {
                            stop_audio_process(&mut child);
                            child = spawn_audio_process(&path, current_pts, volume, muted, rate).ok();
                            play_began = Some(Instant::now());
                            play_rate = rate;
                        }
                    }
                }
                AudioCmd::SetRate(rate) => {
                    if let Some((path, base_pts, volume, muted, _old_rate, paused)) = last_start.clone() {
                        let rate = rate.clamp(0.5, 3.0);
                        let current_pts = elapsed_pts(base_pts, &play_began, play_rate);
                        last_start = Some((path.clone(), current_pts, volume, muted, rate, paused));
                        if !paused {
                            stop_audio_process(&mut child);
                            child = spawn_audio_process(&path, current_pts, volume, muted, rate).ok();
                            play_began = Some(Instant::now());
                            play_rate = rate;
                        }
                    }
                }
                AudioCmd::Pause => {
                    if let Some((path, base_pts, volume, muted, rate, _paused)) = last_start.clone() {
                        let current_pts = elapsed_pts(base_pts, &play_began, play_rate);
                        last_start = Some((path, current_pts, volume, muted, rate, true));
                    }
                    play_began = None;
                    stop_audio_process(&mut child);
                }
                AudioCmd::Play => {
                    if let Some((path, pts, volume, muted, rate, _paused)) = last_start.clone() {
                        last_start = Some((path.clone(), pts, volume, muted, rate, false));
                        if child.is_none() {
                            child = spawn_audio_process(&path, pts, volume, muted, rate).ok();
                            play_began = Some(Instant::now());
                            play_rate = rate;
                        }
                    }
                }
                AudioCmd::Stop => break,
            }
        }

        stop_audio_process(&mut child);
    });

    Some(AudioRuntime { tx, join })
}

/// Compute the current audio position based on how long we've been playing.
fn elapsed_pts(base_pts: Duration, play_began: &Option<Instant>, rate: f32) -> Duration {
    match play_began {
        Some(t) => base_pts + t.elapsed().mul_f32(rate.max(0.5)),
        None => base_pts,
    }
}

fn send_audio_cmd(audio: &mut Option<AudioRuntime>, cmd: AudioCmd) -> io::Result<()> {
    if audio.is_none() {
        *audio = start_audio_runtime();
    }
    if let Some(runtime) = audio.as_ref() {
        runtime
            .tx
            .send(cmd)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "audio runtime disconnected"))
    } else {
        Err(io::Error::other("audio runtime unavailable"))
    }
}

fn stop_audio_runtime(audio: &mut Option<AudioRuntime>) {
    if let Some(runtime) = audio.take() {
        let _ = runtime.tx.send(AudioCmd::Stop);
        let _ = runtime.join.join();
    }
}

fn spawn_audio_process(
    path: &Path,
    pts: Duration,
    volume: f32,
    muted: bool,
    rate: f32,
) -> io::Result<AudioProcess> {
    let vol_percent = if muted {
        0
    } else {
        (volume.clamp(0.0, 1.0) * 100.0).round() as i32
    };

    let ss = format!("{:.3}", pts.as_secs_f64().max(0.0));

    // Use ffmpeg for accurate seeking, pipe decoded audio to ffplay
    let mut ffmpeg_cmd = Command::new(ffmpeg_exe_path());
    apply_no_window(&mut ffmpeg_cmd);
    ffmpeg_cmd
        .arg("-hide_banner")
        .arg("-accurate_seek")
        .arg("-ss")
        .arg(&ss)
        .arg("-i")
        .arg(path)
        .arg("-vn");

    let af = atempo_filter(rate);
    if !af.is_empty() {
        ffmpeg_cmd.arg("-af").arg(&af);
    }

    ffmpeg_cmd
        .arg("-f")
        .arg("wav")
        .arg("pipe:1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let mut ffmpeg_child = ffmpeg_cmd.spawn()?;
    let ffmpeg_stdout = ffmpeg_child
        .stdout
        .take()
        .ok_or_else(|| io::Error::new(io::ErrorKind::Other, "failed to capture ffmpeg stdout"))?;

    // ffplay reads pre-seeked audio from pipe — no seeking needed
    let mut ffplay_cmd = Command::new(ffplay_path());
    apply_no_window(&mut ffplay_cmd);
    ffplay_cmd
        .arg("-nodisp")
        .arg("-autoexit")
        .arg("-loglevel")
        .arg("quiet")
        .arg("-volume")
        .arg(vol_percent.to_string())
        .arg("-")
        .stdin(ffmpeg_stdout)
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let ffplay_child = ffplay_cmd.spawn()?;

    Ok(AudioProcess {
        ffmpeg: ffmpeg_child,
        ffplay: ffplay_child,
    })
}

fn stop_audio_process(proc: &mut Option<AudioProcess>) {
    if let Some(mut p) = proc.take() {
        let _ = p.ffplay.kill();
        let _ = p.ffmpeg.kill();
        let _ = p.ffplay.wait();
        let _ = p.ffmpeg.wait();
    }
}

fn ffmpeg_exe_path() -> PathBuf {
    let mut p = ffprobe_path();
    p.set_file_name(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" });
    p
}

fn ffplay_path() -> PathBuf {
    let mut p = ffprobe_path();
    p.set_file_name(if cfg!(windows) { "ffplay.exe" } else { "ffplay" });
    p
}

fn atempo_filter(rate: f32) -> String {
    let mut remain = rate.clamp(0.5, 3.0) as f64;
    let mut parts = Vec::new();

    while remain > 2.0 {
        parts.push("atempo=2.0".to_string());
        remain /= 2.0;
    }
    while remain < 0.5 {
        parts.push("atempo=0.5".to_string());
        remain /= 0.5;
    }
    parts.push(format!("atempo={:.4}", remain));
    parts.join(",")
}

fn apply_no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
}

fn set_latest_frame(inner: &Arc<Inner>, frame: RgbaImage, pts: Duration) {
    with_state_mut(inner, |s| {
        s.latest_color = rgba_to_color_image(&frame);
        s.latest_frame = Some(frame);
        s.current_pts = pts;
        s.frame_version = s.frame_version.saturating_add(1);
    });
}

fn decode_frame_at(path: &Path, at: Duration) -> io::Result<Option<RgbaImage>> {
    let at_s = format!("{:.3}", at.as_secs_f64().max(0.0));
    let input = path_to_string(path)?;

    let mut cmd = FfmpegCommand::new();
    cmd.hide_banner()
        .seek(at_s)
        .input(input)
        .frames(1)
        .no_audio()
        .format("rawvideo")
        .pix_fmt("rgba")
        .output("-");

    let mut child = cmd.spawn().map_err(|e| io::Error::other(format!("ffmpeg spawn failed: {e}")))?;
    let iter = child
        .iter()
        .map_err(|e| io::Error::other(format!("ffmpeg iter failed: {e}")))?
        .filter_frames();

    let maybe_frame = iter.into_iter().next();

    let _ = child.kill();
    let _ = child.wait();

    if let Some(frame) = maybe_frame {
        let w = frame.width;
        let h = frame.height;
        return Ok(RgbaImage::from_raw(w, h, frame.data));
    }

    Ok(None)
}

fn ensure_ffmpeg_ready() -> io::Result<()> {
    if ffmpeg_is_installed() && ffprobe_is_installed() {
        return Ok(());
    }

    auto_download().map_err(|e| io::Error::other(format!("ffmpeg auto_download failed: {e}")))?;

    if ffmpeg_is_installed() && ffprobe_is_installed() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "ffmpeg/ffprobe not available after auto_download",
        ))
    }
}

fn probe_video_metadata(path: &Path) -> io::Result<(u32, u32, Duration)> {
    let ffprobe = ffprobe_path();
    let output = Command::new(ffprobe)
        .arg("-v")
        .arg("error")
        .arg("-select_streams")
        .arg("v:0")
        .arg("-show_entries")
        .arg("stream=width,height,duration")
        .arg("-show_entries")
        .arg("format=duration")
        .arg("-of")
        .arg("default=noprint_wrappers=1:nokey=1")
        .arg(path)
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .output()
        .map_err(|e| io::Error::other(format!("ffprobe failed: {e}")))?;

    if !output.status.success() {
        return Err(io::Error::other("ffprobe exited with non-zero status"));
    }

    let text = String::from_utf8_lossy(&output.stdout);
    let mut nums = text
        .lines()
        .filter_map(|line| line.trim().parse::<f64>().ok())
        .collect::<Vec<_>>();

    if nums.len() < 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "ffprobe did not return width/height",
        ));
    }

    let width = nums.remove(0).round().clamp(1.0, u32::MAX as f64) as u32;
    let height = nums.remove(0).round().clamp(1.0, u32::MAX as f64) as u32;
    let duration_s = nums.into_iter().find(|v| v.is_finite() && *v > 0.0).unwrap_or(0.0);

    Ok((width, height, Duration::from_secs_f64(duration_s)))
}

fn rgba_to_color_image(img: &RgbaImage) -> Option<ColorImage> {
    let w = img.width() as usize;
    let h = img.height() as usize;
    if w == 0 || h == 0 {
        return None;
    }
    Some(ColorImage::from_rgba_unmultiplied([w, h], img.as_raw()))
}

fn clamp_to_duration(inner: &Arc<Inner>, value: Duration) -> Duration {
    with_state_ref(inner, |s| value.min(s.duration))
}

fn path_to_string(path: &Path) -> io::Result<String> {
    match path.to_str() {
        Some(s) => Ok(s.to_string()),
        None => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "video path is not valid UTF-8",
        )),
    }
}

fn with_state_mut(inner: &Arc<Inner>, f: impl FnOnce(&mut PlayerState)) {
    match inner.state.lock() {
        Ok(mut s) => f(&mut s),
        Err(poisoned) => {
            let mut s = poisoned.into_inner();
            f(&mut s);
        }
    }
}

fn with_state_mut_ret<T>(inner: &Arc<Inner>, f: impl FnOnce(&mut PlayerState) -> T) -> T {
    match inner.state.lock() {
        Ok(mut s) => f(&mut s),
        Err(poisoned) => {
            let mut s = poisoned.into_inner();
            f(&mut s)
        }
    }
}

fn with_state_ref<T>(inner: &Arc<Inner>, f: impl FnOnce(&PlayerState) -> T) -> T {
    match inner.state.lock() {
        Ok(s) => f(&s),
        Err(poisoned) => {
            let s = poisoned.into_inner();
            f(&s)
        }
    }
}
