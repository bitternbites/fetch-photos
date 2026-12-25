//! JNI bindings for the Android app (Kotlin `app.fetchphotos.Native`).
//!
//! The app holds one MVU `Engine` as an opaque `long`. It sends UI messages as JSON
//! with `engineDispatch` and renders the JSON view from `engineView`. No call blocks
//! on the camera: all camera work runs on the engine's own threads.

use crate::runtime::{Config, Engine};
use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jbyteArray, jint, jlong, jstring};
use jni::JNIEnv;
use std::panic::{catch_unwind, AssertUnwindSafe};

fn engine<'a>(h: jlong) -> Option<&'a Engine> {
    if h == 0 {
        None
    } else {
        Some(unsafe { &*(h as *const Engine) })
    }
}

fn guard<T>(default: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(default)
}

fn jstr(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_app_fetchphotos_Native_engineStart<'l>(
    mut env: JNIEnv<'l>,
    _c: JClass<'l>,
    data_dir: JString<'l>,
    guid: JByteArray<'l>,
    name: JString<'l>,
) -> jlong {
    let dir: String = env.get_string(&data_dir).map(|s| s.into()).unwrap_or_default();
    let name: String = env.get_string(&name).map(|s| s.into()).unwrap_or_else(|_| "Fetch Photos".into());
    let g = env.convert_byte_array(&guid).unwrap_or_default();
    guard(0, || {
        let mut cfg = Config::new(dir);
        cfg.name = name;
        if g.len() == 16 {
            cfg.guid.copy_from_slice(&g);
        }
        Box::into_raw(Box::new(Engine::start(cfg))) as jlong
    })
}

#[no_mangle]
pub extern "system" fn Java_app_fetchphotos_Native_engineStop<'l>(_env: JNIEnv<'l>, _c: JClass<'l>, h: jlong) {
    if h != 0 {
        let e = unsafe { Box::from_raw(h as *mut Engine) };
        guard((), move || drop(e));
    }
}

/// Sends one UI message (JSON). Returns null on success, or the parse error.
#[no_mangle]
pub extern "system" fn Java_app_fetchphotos_Native_engineDispatch<'l>(mut env: JNIEnv<'l>, _c: JClass<'l>, h: jlong, json: JString<'l>) -> jstring {
    let text: String = env.get_string(&json).map(|s| s.into()).unwrap_or_default();
    let Some(e) = engine(h) else { return jstr(&mut env, "no engine") };
    match guard(Err("panic".to_string()), || e.dispatch_json(&text)) {
        Ok(()) => std::ptr::null_mut(),
        Err(err) => jstr(&mut env, &err),
    }
}

/// The view as JSON; `items` is included only when it changed since `knownItemsVersion`.
#[no_mangle]
pub extern "system" fn Java_app_fetchphotos_Native_engineView<'l>(mut env: JNIEnv<'l>, _c: JClass<'l>, h: jlong, known: jlong) -> jstring {
    let Some(e) = engine(h) else { return std::ptr::null_mut() };
    let s = guard(String::from("{}"), || e.view_json(known as u64));
    jstr(&mut env, &s)
}

#[no_mangle]
pub extern "system" fn Java_app_fetchphotos_Native_engineThumb<'l>(env: JNIEnv<'l>, _c: JClass<'l>, h: jlong, handle: jint) -> jbyteArray {
    match engine(h).and_then(|e| guard(None, || e.thumb(handle as u32))) {
        Some(b) => env.byte_array_from_slice(&b).map(|a| a.into_raw()).unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "system" fn Java_app_fetchphotos_Native_engineLog<'l>(mut env: JNIEnv<'l>, _c: JClass<'l>, h: jlong) -> jstring {
    let Some(e) = engine(h) else { return std::ptr::null_mut() };
    let s = guard(Vec::new(), || e.take_log()).join("\n");
    jstr(&mut env, &s)
}

/// Parses a camera QR code; returns JSON {ssid, password, model, mac}, or null if it is not one.
#[no_mangle]
pub extern "system" fn Java_app_fetchphotos_Native_parseCameraQr<'l>(mut env: JNIEnv<'l>, _c: JClass<'l>, text: JString<'l>) -> jstring {
    let t: String = env.get_string(&text).map(|s| s.into()).unwrap_or_default();
    match guard(None, || crate::qr::parse_camera_qr(&t)) {
        Some(q) => jstr(&mut env, &q.to_json()),
        None => std::ptr::null_mut(),
    }
}

/// The JPEG that would print for this photo, paper ("card"/"square") and layout JSON
/// (`{"mode":"fit"}` or `{"mode":"fill","focusX":..,"focusY":..}`); null if it cannot be read.
#[no_mangle]
pub extern "system" fn Java_app_fetchphotos_Native_printPreview<'l>(
    mut env: JNIEnv<'l>,
    _c: JClass<'l>,
    path: JString<'l>,
    paper: JString<'l>,
    layout: JString<'l>,
) -> jbyteArray {
    let path: String = env.get_string(&path).map(|s| s.into()).unwrap_or_default();
    let paper: String = env.get_string(&paper).map(|s| s.into()).unwrap_or_default();
    let layout: String = env.get_string(&layout).map(|s| s.into()).unwrap_or_default();
    let out = guard(None, || {
        let paper: crate::print_image::Paper = serde_json::from_value(serde_json::Value::String(paper)).ok()?;
        let layout: crate::print_image::Layout = serde_json::from_str(&layout).unwrap_or_default();
        crate::print_image::preview::render_file(&path, paper, layout).ok()
    });
    match out {
        Some(b) => env.byte_array_from_slice(&b).map(|a| a.into_raw()).unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    }
}
