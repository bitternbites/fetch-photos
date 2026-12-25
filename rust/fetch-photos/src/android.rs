//! JNI bindings for the Kotlin object `app.fetchphotos.Native`. The app holds
//! one `Engine` as an opaque `long`, sends UI messages as JSON and renders the
//! JSON view. No call blocks on the camera, whose work runs on engine threads.

use crate::runtime::{Config, Engine};
use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jbyteArray, jint, jlong, jstring};
use jni::JNIEnv;
use log::{error, warn};
use std::panic::{catch_unwind, AssertUnwindSafe};

fn engine<'a>(h: jlong) -> Option<&'a Engine> {
    if h == 0 {
        None
    } else {
        // The handle comes from `engineStart` and stays valid until the app
        // calls `engineStop`, after which it never passes it again.
        Some(unsafe { &*(h as *const Engine) })
    }
}

/// Runs `f` and returns `default` if it panics, since a panic must never
/// cross into the JVM.
fn guard<T>(default: T, f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| {
        error!("Native call panicked");
        default
    })
}

fn jstr(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_app_fetchphotos_Native_engineStart<'l>(
    mut env: JNIEnv<'l>,
    _c: JClass<'l>,
    data_home: JString<'l>,
    guid: JByteArray<'l>,
    name: JString<'l>,
) -> jlong {
    let data_home: String = env
        .get_string(&data_home)
        .map(|s| s.into())
        .unwrap_or_default();
    let name: String = env
        .get_string(&name)
        .map(|s| s.into())
        .unwrap_or_else(|_| "Fetch Photos".into());
    let g = env.convert_byte_array(&guid).unwrap_or_default();
    guard(0, || {
        let mut cfg = Config::new(data_home);
        cfg.name = name;
        if g.len() == 16 {
            cfg.guid.copy_from_slice(&g);
        }
        Box::into_raw(Box::new(Engine::start(cfg))) as jlong
    })
}

#[no_mangle]
pub extern "system" fn Java_app_fetchphotos_Native_engineStop<'l>(
    _env: JNIEnv<'l>,
    _c: JClass<'l>,
    h: jlong,
) {
    if h != 0 {
        let e = unsafe { Box::from_raw(h as *mut Engine) };
        guard((), move || drop(e));
    }
}

/// Sends one UI message as JSON and returns null, or the parse error.
#[no_mangle]
pub extern "system" fn Java_app_fetchphotos_Native_engineDispatch<'l>(
    mut env: JNIEnv<'l>,
    _c: JClass<'l>,
    h: jlong,
    json: JString<'l>,
) -> jstring {
    let text: String = env.get_string(&json).map(|s| s.into()).unwrap_or_default();
    let Some(e) = engine(h) else {
        return jstr(&mut env, "no engine");
    };
    match guard(Err("panic".to_string()), || e.dispatch_json(&text)) {
        Ok(()) => std::ptr::null_mut(),
        Err(err) => jstr(&mut env, &err),
    }
}

/// Returns the view as JSON, where `items` is present only when it changed
/// since `knownItemsVersion`.
#[no_mangle]
pub extern "system" fn Java_app_fetchphotos_Native_engineView<'l>(
    mut env: JNIEnv<'l>,
    _c: JClass<'l>,
    h: jlong,
    known: jlong,
) -> jstring {
    let Some(e) = engine(h) else {
        return std::ptr::null_mut();
    };
    let s = guard(String::from("{}"), || e.view_json(known as u64));
    jstr(&mut env, &s)
}

#[no_mangle]
pub extern "system" fn Java_app_fetchphotos_Native_engineThumb<'l>(
    env: JNIEnv<'l>,
    _c: JClass<'l>,
    h: jlong,
    handle: jint,
) -> jbyteArray {
    match engine(h).and_then(|e| guard(None, || e.thumb(handle as u32))) {
        Some(b) => env
            .byte_array_from_slice(&b)
            .map(|a| a.into_raw())
            .unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    }
}

#[no_mangle]
pub extern "system" fn Java_app_fetchphotos_Native_engineLog<'l>(
    mut env: JNIEnv<'l>,
    _c: JClass<'l>,
    h: jlong,
) -> jstring {
    let Some(e) = engine(h) else {
        return std::ptr::null_mut();
    };
    let s = guard(Vec::new(), || e.take_log()).join("\n");
    jstr(&mut env, &s)
}

/// Parses a camera QR code into JSON with `ssid`, `password`, `model` and
/// `mac`, or returns null when the text is not one.
#[no_mangle]
pub extern "system" fn Java_app_fetchphotos_Native_parseCameraQr<'l>(
    mut env: JNIEnv<'l>,
    _c: JClass<'l>,
    text: JString<'l>,
) -> jstring {
    let t: String = env.get_string(&text).map(|s| s.into()).unwrap_or_default();
    match guard(None, || crate::qr::parse_camera_qr(&t)) {
        Some(q) => jstr(&mut env, &q.to_json()),
        None => std::ptr::null_mut(),
    }
}

/// Returns the JPEG that would print for this photo on paper "card" or
/// "square" with a layout such as `{"mode":"fill","focusX":0.5}`, or null when
/// the photo cannot be read.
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
    let layout: String = env
        .get_string(&layout)
        .map(|s| s.into())
        .unwrap_or_default();
    let out = guard(None, || {
        let paper: crate::print_image::Paper =
            serde_json::from_value(serde_json::Value::String(paper.clone()))
                .inspect_err(|e| warn!("Failed to read paper {paper} due to {e}, rejected"))
                .ok()?;
        let layout: crate::print_image::Layout = serde_json::from_str(&layout)
            .inspect_err(|e| warn!("Failed to read layout {layout} due to {e}, ignored"))
            .unwrap_or_default();
        crate::print_image::preview::render_file(&path, paper, layout)
            .inspect_err(|e| warn!("Failed to preview {path} due to {e}, rejected"))
            .ok()
    });
    match out {
        Some(b) => env
            .byte_array_from_slice(&b)
            .map(|a| a.into_raw())
            .unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    }
}
