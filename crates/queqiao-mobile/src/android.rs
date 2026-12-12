//! The core for Android: the native methods of `com.queqiao.app.Core` (JNI). Frames, sound packets and the sound's
//! samples are copied into direct ByteBuffers the app keeps (no copy on the Java side).

use std::time::Duration;

use jni::JNIEnv;
use jni::objects::{JByteArray, JByteBuffer, JClass, JLongArray, JString};
use jni::sys::{jboolean, jint, jlong, jstring};

use crate::Core;

// Android's log (liblog, in every Android): the session's network lines go to logcat (`crate::trace`).
#[link(name = "log")]
unsafe extern "C" {
    fn __android_log_write(
        priority: std::ffi::c_int,
        tag: *const std::ffi::c_char,
        text: *const std::ffi::c_char,
    ) -> std::ffi::c_int;
}

/// `line` to logcat at the info level, tag QueqiaoNet.
pub(crate) fn log(line: &str) {
    const INFO: std::ffi::c_int = 4;
    if let Ok(text) = std::ffi::CString::new(line) {
        unsafe { __android_log_write(INFO, c"QueqiaoNet".as_ptr(), text.as_ptr()) };
    }
}

fn core<'a>(handle: jlong) -> Option<&'a Core> {
    unsafe { (handle as *const Core).as_ref() }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_queqiao_app_Core_start(
    mut env: JNIEnv,
    _class: JClass,
    folder: JString,
    device_name: JString,
) -> jlong {
    let folder: String = env.get_string(&folder).map(Into::into).unwrap_or_default();
    let name: String = env
        .get_string(&device_name)
        .map(Into::into)
        .unwrap_or_default();
    Box::into_raw(Box::new(Core::start(&folder, &name))) as jlong
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_queqiao_app_Core_stop(_env: JNIEnv, _class: JClass, handle: jlong) {
    if handle != 0 {
        drop(unsafe { Box::from_raw(handle as *mut Core) });
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_queqiao_app_Core_command(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
    json: JString,
) -> jboolean {
    let Some(core) = core(handle) else {
        return 0;
    };
    let json: String = env.get_string(&json).map(Into::into).unwrap_or_default();
    u8::from(core.command(&json))
}

/// A complete invitation as "id/code", or null for an ordinary edit.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_queqiao_app_Core_parseInvitation(
    mut env: JNIEnv,
    _class: JClass,
    text: JString,
) -> jstring {
    let text: String = env.get_string(&text).map(Into::into).unwrap_or_default();
    crate::parse_invitation(&text)
        .and_then(|pair| env.new_string(pair).ok())
        .map(|text| text.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// The next event as JSON, or null when none came within `timeout_ms`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_queqiao_app_Core_nextEvent(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    timeout_ms: jint,
) -> jstring {
    let Some(core) = core(handle) else {
        return std::ptr::null_mut();
    };
    match core.next_event(Duration::from_millis(timeout_ms.max(0) as u64)) {
        Some(event) => env
            .new_string(event)
            .map(|text| text.into_raw())
            .unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_queqiao_app_Core_videoDecoded(
    _env: JNIEnv, _class: JClass, handle: jlong, micros: jint, delayed: jboolean,
) {
    if let Some(core) = core(handle) {
        core.video_decoded(micros.max(0) as u32, delayed != 0);
    }
}

/// The next frame into `out` (a direct ByteBuffer): its length, 0 if none came, minus its length if `out` is too
/// small. `info`: [codec (0 H.264, 1 AV1, 2 H.265), after a loss (0/1), time in 90 kHz units].
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_queqiao_app_Core_nextFrame(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    timeout_ms: jint,
    out: JByteBuffer,
    info: JLongArray,
) -> jint {
    let Some(core) = core(handle) else {
        return 0;
    };
    let Some(frame) = core.next_frame(Duration::from_millis(timeout_ms.max(0) as u64)) else {
        return 0;
    };
    let (Ok(address), Ok(capacity)) = (
        env.get_direct_buffer_address(&out),
        env.get_direct_buffer_capacity(&out),
    ) else {
        return 0;
    };
    if frame.data.len() > capacity {
        return -(frame.data.len() as jint);
    }
    unsafe { std::ptr::copy_nonoverlapping(frame.data.as_ptr(), address, frame.data.len()) };
    let values = [
        jlong::from(crate::codec_number(frame.codec)),
        jlong::from(frame.after_loss),
        frame.time_90khz as jlong,
    ];
    let _ = env.set_long_array_region(&info, 0, &values);
    frame.data.len() as jint
}

/// The next Opus packet into `out`: as `nextFrame`; `time[0]` its time in 48 kHz units.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_queqiao_app_Core_nextAudio(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    timeout_ms: jint,
    out: JByteBuffer,
    time: JLongArray,
) -> jint {
    let Some(core) = core(handle) else {
        return 0;
    };
    let Some(packet) = core.next_audio(Duration::from_millis(timeout_ms.max(0) as u64)) else {
        return 0;
    };
    let (Ok(address), Ok(capacity)) = (
        env.get_direct_buffer_address(&out),
        env.get_direct_buffer_capacity(&out),
    ) else {
        return 0;
    };
    if packet.data.len() > capacity {
        return -(packet.data.len() as jint);
    }
    unsafe { std::ptr::copy_nonoverlapping(packet.data.as_ptr(), address, packet.data.len()) };
    let _ = env.set_long_array_region(&time, 0, &[packet.time_48khz as jlong]);
    packet.data.len() as jint
}

/// The PC's sound for the speaker: `frames` stereo frames of 16-bit samples (48 kHz, native byte order) from the
/// jitter buffer into `out` (a direct ByteBuffer), always all of them (made up or silent where nothing came). 1 while
/// sound plays, 0 when it has been idle a while (nothing came, or the session paused: the player may pause its
/// output and ask again a little later), -1 if `out` is too small.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_queqiao_app_Core_pullAudio(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    out: JByteBuffer,
    frames: jint,
) -> jint {
    let Some(core) = core(handle) else {
        return -1;
    };
    let samples = frames.max(0) as usize * 2;
    let (Ok(address), Ok(capacity)) = (
        env.get_direct_buffer_address(&out),
        env.get_direct_buffer_capacity(&out),
    ) else {
        return -1;
    };
    if capacity < samples * 2 {
        return -1;
    }
    let playing = if address.cast::<i16>().is_aligned() {
        let pcm = unsafe { std::slice::from_raw_parts_mut(address.cast::<i16>(), samples) };
        core.playout().pull_i16(pcm)
    } else {
        let mut pcm = vec![0i16; samples];
        let playing = core.playout().pull_i16(&mut pcm);
        unsafe { std::ptr::copy_nonoverlapping(pcm.as_ptr().cast::<u8>(), address, samples * 2) };
        playing
    };
    jint::from(playing)
}

/// The update feed's address (queqiao-update's `FEED`): the APK's manifest is `<feed>queqiao-update-apk.json`, its
/// signature `<feed>queqiao-update-apk.json.sig`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_queqiao_app_Core_updateFeed(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    env.new_string(queqiao_update::FEED)
        .map(|text| text.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// The APK's manifest as fetched (`manifest`, its exact bytes) and its signature, checked for the app at version
/// `current` that has seen manifests up to `newest_seen` (Unix seconds): JSON (`crate::update::update_offer`).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_queqiao_app_Core_checkUpdate(
    mut env: JNIEnv,
    _class: JClass,
    manifest: JByteArray,
    signature: JString,
    current: JString,
    newest_seen: jlong,
) -> jstring {
    let manifest = env.convert_byte_array(&manifest).unwrap_or_default();
    let signature: String = env
        .get_string(&signature)
        .map(Into::into)
        .unwrap_or_default();
    let current: String = env.get_string(&current).map(Into::into).unwrap_or_default();
    let answer =
        crate::update::update_offer(&manifest, &signature, &current, newest_seen.max(0) as u64);
    env.new_string(answer)
        .map(|text| text.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// `Core.microphone`: what the app recorded of the phone's microphone, `frames` mono 16-bit samples (native byte order)
/// at `rate` Hz in `pcm` (direct). True while the phone records for the PC (the "microphone" event's "record"); false
/// when it does not (the app stops recording), or for a bad buffer.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_queqiao_app_Core_microphone(
    env: JNIEnv,
    _class: JClass,
    handle: jlong,
    pcm: JByteBuffer,
    frames: jint,
    rate: jint,
) -> jboolean {
    let Some(core) = core(handle) else {
        return 0;
    };
    let Some(length) = (frames.max(0) as usize).checked_mul(2) else {
        return 0;
    };
    let (Ok(address), Ok(capacity)) = (
        env.get_direct_buffer_address(&pcm),
        env.get_direct_buffer_capacity(&pcm),
    ) else {
        return 0;
    };
    if capacity < length || rate <= 0 {
        return 0;
    }
    let bytes = unsafe { std::slice::from_raw_parts(address.cast_const(), length) };
    let samples: Vec<f32> = bytes
        .chunks_exact(2)
        .map(|pair| f32::from(i16::from_ne_bytes([pair[0], pair[1]])) / 32768.0)
        .collect();
    jboolean::from(core.microphone_pcm(&samples, rate as u32))
}
