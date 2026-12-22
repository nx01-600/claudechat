//! Voice messages to text: whisper.cpp (large-v3-turbo q8_0) on the GPU through Vulkan, the same
//! engine and model file claudeTalk uses. The model loads on the first voice message and is
//! dropped after IDLE_UNLOAD without one, so the daemon stays small most of the time.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

const IDLE_UNLOAD: Duration = Duration::from_secs(15 * 60);
const MODEL_FILE: &str = "ggml-large-v3-turbo-q8_0.bin";
/// Where `remoteagent setup` downloads the model from (whisper.cpp's own model repo).
pub const MODEL_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q8_0.bin";

/// REMOTEAGENT_WHISPER_MODEL, else claudeTalk's copy if there is one (same model, no second
/// download), else ~/.remoteagent/models (where `remoteagent setup` downloads it).
pub fn model_path() -> PathBuf {
    if let Some(p) = std::env::var_os("REMOTEAGENT_WHISPER_MODEL") {
        return p.into();
    }
    let talk = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("claudeTalk").join("models").join(MODEL_FILE);
    if talk.is_file() { talk } else { crate::paths::home().join("models").join(MODEL_FILE) }
}

/// whisper.cpp's index of the first discrete GPU: on a hybrid laptop the iGPU comes first in
/// Vulkan's order and Whisper runs there ~50x slower.
fn pick_gpu() -> i32 {
    use whisper_rs_sys::*;
    let mut gpus = 0;
    unsafe {
        for i in 0..ggml_backend_dev_count() {
            let kind = ggml_backend_dev_type(ggml_backend_dev_get(i));
            if kind == ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_GPU {
                return gpus;
            }
            if kind == ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_IGPU {
                gpus += 1;
            }
        }
    }
    0
}

/// Whisper's initial prompt: the words it otherwise hears as "Cloud", "Sony" or "club de chat".
fn vocabulary(names: &[String]) -> String {
    let mut s = String::from("Claude, Claude Code, remoteagent, claudechat, claudeTalk, claudeconnect, Claude Chat, Sonnet 5.6, Opus, Haiku, Fable, Anthropic, GitHub, commit, deploy, Supabase, Roblox Studio, Rust");
    for n in names {
        s.push_str(", ");
        s.extend(n.chars().filter(|c| *c != '\0'));
    }
    s.push('.');
    s
}

struct Inner {
    ctx: Option<WhisperContext>,
    last_use: Instant,
}

#[derive(Clone)]
pub struct Stt(Arc<Mutex<Inner>>);

impl Stt {
    pub fn new() -> Self {
        let s = Self(Arc::new(Mutex::new(Inner { ctx: None, last_use: Instant::now() })));
        let weak = Arc::downgrade(&s.0);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_secs(60));
                let Some(inner) = weak.upgrade() else { return };
                let mut g = inner.lock().unwrap();
                if g.ctx.is_some() && g.last_use.elapsed() > IDLE_UNLOAD {
                    g.ctx = None;
                }
            }
        });
        s
    }

    /// Blocking: decode with ffmpeg, then run Whisper. Call from spawn_blocking.
    /// `names`: open sessions, so Whisper spells them right.
    pub fn transcribe(&self, audio: &Path, names: &[String]) -> anyhow::Result<String> {
        let pcm = decode(audio)?;
        let mut g = self.0.lock().unwrap();
        if g.ctx.is_none() {
            let path = model_path();
            anyhow::ensure!(path.is_file(), "no Whisper model at {} (run `remoteagent setup` to download it)", path.display());
            let device = pick_gpu();
            let load = |gpu: bool| {
                let mut p = WhisperContextParameters::default();
                p.use_gpu(gpu);
                p.gpu_device(device);
                WhisperContext::new_with_params(&path, p)
            };
            g.ctx = Some(load(true).or_else(|_| load(false))?);
        }
        g.last_use = Instant::now();
        let mut state = g.ctx.as_ref().unwrap().create_state()?;
        let mut p = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        p.set_language(Some("auto"));
        p.set_print_progress(false);
        p.set_print_realtime(false);
        p.set_print_special(false);
        p.set_print_timestamps(false);
        p.set_suppress_blank(true);
        p.set_initial_prompt(&vocabulary(names));
        state.full(p, &pcm)?;
        let text: String = state.as_iter().map(|s| s.to_string()).collect();
        g.last_use = Instant::now();
        Ok(text.trim().to_string())
    }
}

/// Any audio file to 16 kHz mono f32, through ffmpeg (Element and Telegram send Ogg/Opus).
fn decode(audio: &Path) -> anyhow::Result<Vec<f32>> {
    let mut cmd = std::process::Command::new("ffmpeg");
    cmd.args(["-loglevel", "error", "-i"]).arg(audio).args(["-f", "f32le", "-ac", "1", "-ar", "16000", "-"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().map_err(|e| anyhow::anyhow!("ffmpeg could not run ({e}): install it with `winget install Gyan.FFmpeg` and restart remoteagent"))?;
    anyhow::ensure!(out.status.success(), "ffmpeg: {}", String::from_utf8_lossy(&out.stderr).trim());
    Ok(out.stdout.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}
