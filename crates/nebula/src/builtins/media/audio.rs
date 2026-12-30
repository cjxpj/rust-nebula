//! 声音播放原语：`$播放声音$` / `$停止声音$`。
//!
//! Windows 走 winmm（MCI 支持 wav / mp3，失败回退 PlaySound 仅 wav）；
//! Linux 依次尝试 paplay / aplay，macOS 走 afplay。播放异步进行，词库立即返回。

use crate::base::error::Result;
use crate::builtins::{err};
use crate::runtime::core::inputs::DicInputs;
use crate::runtime::core::value::Value;

pub(crate) fn play(d: &mut DicInputs) -> Result<Value> {
    let path = d.inputs.string(1).trim().to_string();
    if path.is_empty() {
        return Err(err("播放声音需要文件路径"));
    }
    let resolved = crate::base::paths::resolve_app_path(&path);
    if !resolved.is_file() {
        return Err(err(format!("音频文件不存在：{path}")));
    }
    let volume = d
        .inputs
        .string(2)
        .trim()
        .parse::<i32>()
        .ok()
        .map(|v| v.clamp(0, 100))
        .unwrap_or(80);
    platform::play(&resolved.to_string_lossy(), volume)?;
    Ok(Value::Str(String::new()))
}

pub(crate) fn stop(_d: &mut DicInputs) -> Result<Value> {
    platform::stop();
    Ok(Value::Str(String::new()))
}


#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::{Mutex, OnceLock};

    use crate::base::error::Result;
    use crate::builtins::err;

    type MciSendStringW =
        unsafe extern "system" fn(*const u16, *mut u16, u32, *mut c_void) -> u32;
    type PlaySoundW = unsafe extern "system" fn(*const u16, *mut c_void, u32) -> i32;

    struct WinMm {
        _lib: libloading::Library,
        mci: Option<MciSendStringW>,
        play_sound: Option<PlaySoundW>,
    }

    // 函数指针只在 winmm 句柄存活期内使用，安全跨线程。
    unsafe impl Send for WinMm {}
    unsafe impl Sync for WinMm {}

    static API: OnceLock<Option<WinMm>> = OnceLock::new();
    static LOCK: Mutex<()> = Mutex::new(());

    const ALIAS: &str = "nebula_audio";
    const SND_FILENAME: u32 = 0x0002_0000;
    const SND_ASYNC: u32 = 0x0001;
    const SND_NODEFAULT: u32 = 0x0002;

    fn load() -> Option<&'static WinMm> {
        API.get_or_init(|| unsafe {
            let lib = libloading::Library::new("winmm.dll").ok()?;
            let mci = lib
                .get::<MciSendStringW>(b"mciSendStringW\0")
                .map(|s| *s)
                .ok();
            let play_sound = lib
                .get::<PlaySoundW>(b"PlaySoundW\0")
                .map(|s| *s)
                .ok();
            Some(WinMm {
                _lib: lib,
                mci,
                play_sound,
            })
        })
        .as_ref()
    }

    fn wide(text: &str) -> Vec<u16> {
        let mut units: Vec<u16> = std::ffi::OsStr::new(text).encode_wide().collect();
        units.push(0);
        units
    }

    fn mci(api: &WinMm, cmd: &str) -> u32 {
        let Some(f) = api.mci else { return 1 };
        let w = wide(cmd);
        let mut buf = [0u16; 256];
        unsafe { f(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32, std::ptr::null_mut()) }
    }

    pub(super) fn play(path: &str, volume: i32) -> Result<()> {
        let Some(api) = load() else {
            return Err(err("无法加载 winmm.dll，音频播放不可用"));
        };
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ext = std::path::Path::new(path)
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if api.mci.is_some() {
            let _ = mci(api, &format!("close {ALIAS}"));
            let mut opened = false;
            let kinds: &[&str] = if ext == "wav" {
                &["waveaudio", "mpegvideo"]
            } else {
                &["mpegvideo", "waveaudio"]
            };
            for kind in kinds {
                let cmd = format!("open \"{path}\" type {kind} alias {ALIAS}");
                if mci(api, &cmd) == 0 {
                    opened = true;
                    break;
                }
            }
            if opened {
                let _ = mci(
                    api,
                    &format!("setaudio {ALIAS} volume to {}", (volume * 10).clamp(0, 1000)),
                );
                if mci(api, &format!("play {ALIAS} from 0")) == 0 {
                    return Ok(());
                }
                let _ = mci(api, &format!("close {ALIAS}"));
            }
        }
        // WAV 回退到 PlaySound（异步播放，再次播放会打断上一段）。
        if ext == "wav" {
            if let Some(f) = api.play_sound {
                let w = wide(path);
                let ok = unsafe {
                    f(
                        w.as_ptr(),
                        std::ptr::null_mut(),
                        SND_FILENAME | SND_ASYNC | SND_NODEFAULT,
                    )
                };
                if ok != 0 {
                    return Ok(());
                }
            }
        }
        Err(err(format!("播放声音失败：{path}")))
    }

    pub(super) fn stop() {
        let Some(api) = load() else { return };
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if api.mci.is_some() {
            let _ = mci(api, &format!("stop {ALIAS}"));
            let _ = mci(api, &format!("close {ALIAS}"));
        }
        if let Some(f) = api.play_sound {
            unsafe {
                f(std::ptr::null(), std::ptr::null_mut(), 0);
            }
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use std::process::Child;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    use std::process::{Command, Stdio};
    use std::sync::Mutex;

    use crate::base::error::Result;
    use crate::builtins::err;

    static CHILD: Mutex<Option<Child>> = Mutex::new(None);

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn spawn(cmd: &str, args: &[&str], path: &str, volume: i32) -> bool {
        let mut c = Command::new(cmd);
        for a in args {
            if *a == "{VOLUME}" {
                c.arg(volume.to_string());
            } else {
                c.arg(a);
            }
        }
        c.arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match c.spawn() {
            Ok(child) => {
                let mut slot = CHILD.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(mut old) = slot.take() {
                    let _ = old.kill();
                }
                *slot = Some(child);
                true
            }
            Err(_) => false,
        }
    }

    pub(super) fn play(path: &str, volume: i32) -> Result<()> {
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let _ = volume;
        #[cfg(target_os = "macos")]
        {
            let vol = (volume as f32 * 128.0 / 100.0).round() as i32;
            if spawn("afplay", &["-v", "{VOLUME}"], path, vol) {
                return Ok(());
            }
        }
        #[cfg(target_os = "linux")]
        {
            if spawn("paplay", &[], path, volume) {
                return Ok(());
            }
            if spawn("aplay", &["-q"], path, volume) {
                return Ok(());
            }
        }
        Err(err(format!("播放声音失败：{path}")))
    }

    pub(super) fn stop() {
        let mut slot = CHILD.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut child) = slot.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
