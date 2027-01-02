//! 异步播放纯 Rust 合成的计时完成双音风铃提示音（零外部文件、无设备静默降级、绝不阻塞 UI）。

use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};

use windows::{
    Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC},
    core::PCWSTR,
};

static CHIME_WAV: OnceLock<Vec<u8>> = OnceLock::new();
static PLAYING: AtomicBool = AtomicBool::new(false);

fn chime_wav_bytes() -> &'static [u8] {
    CHIME_WAV.get_or_init(af_audio::chime::synthesize_completion_chime_wav)
}

/// 在短生命周期后台线程播放一次清脆完成提示音；播放中或无音频设备时静默跳过。
pub(in crate::native) fn play_completion_chime_async() {
    if PLAYING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("afd-timer-chime".into())
        .spawn(|| {
            let wav = chime_wav_bytes();
            // SAFETY: `wav` 指向进程生命周期有效的 `'static` RIFF/WAVE 内存块，
            // `SND_MEMORY | SND_SYNC | SND_NODEFAULT` 同步读取后才释放 `PLAYING` 标记，
            // 任何设备缺失或错误均返回 `false` 静默降级。
            unsafe {
                let _ = PlaySoundW(
                    PCWSTR(wav.as_ptr().cast::<u16>()),
                    None,
                    SND_MEMORY | SND_SYNC | SND_NODEFAULT,
                );
            }
            PLAYING.store(false, Ordering::Release);
        });
    if spawned.is_err() {
        PLAYING.store(false, Ordering::Release);
    }
}
