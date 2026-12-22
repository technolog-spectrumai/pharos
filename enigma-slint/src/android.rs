//! Android only: the system's file picker, through `MainActivity.java`.
//!
//! Native code cannot receive an activity's result, so a small Java activity
//! (android/java/…/MainActivity.java, a `NativeActivity`) opens the picker,
//! reads the chosen picture into memory and calls [`picked`] with its bytes.
//! No permission is needed and nothing is written to storage.

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use anyhow::{anyhow, Result};
use jni::objects::{JByteArray, JObject, JString};
use jni::{JNIEnv, JavaVM, NativeMethod};
use slint::android::AndroidApp;
use tokio::sync::oneshot;

type Answer = Option<Result<Vec<u8>>>;

static APP: OnceLock<AndroidApp> = OnceLock::new();
/// Whether `MainActivity.picked` is bound to this library.
static READY: OnceLock<bool> = OnceLock::new();
/// Who waits for the picker's answer. One at a time: a second request drops
/// the first, which then reads as "nothing chosen".
static WAITING: Mutex<Option<oneshot::Sender<Answer>>> = Mutex::new(None);

/// Binds the Java side to this library. Call once, at start.
pub fn init(app: &AndroidApp) {
    let _ = APP.set(app.clone());
    let bound = with_activity(|env, activity| {
        let class = env.get_object_class(activity)?;
        let method = NativeMethod { name: "picked".into(), sig: "([BLjava/lang/String;)V".into(), fn_ptr: picked as *mut c_void };
        env.register_native_methods(&class, &[method])?;
        Ok(())
    });
    if let Err(e) = &bound {
        eprintln!("enigma: no file picker: {e}");
    }
    let _ = READY.set(bound.is_ok());
}

/// A picture the person chooses in the system's picker: its bytes, or `None`
/// when they choose none.
pub async fn pick_picture() -> Answer {
    if READY.get() != Some(&true) {
        return Some(Err(anyhow!("the file picker is not available in this build")));
    }
    let (tx, rx) = oneshot::channel();
    *WAITING.lock().unwrap() = Some(tx);
    let asked = with_activity(|env, activity| {
        env.call_method(activity, "pickPicture", "()V", &[])?;
        Ok(())
    });
    if let Err(e) = asked {
        WAITING.lock().unwrap().take();
        return Some(Err(e));
    }
    rx.await.ok().flatten()
}

/// Runs `f` with a JNI environment for this thread and the activity.
fn with_activity<T>(f: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<T>) -> Result<T> {
    let app = APP.get().ok_or_else(|| anyhow!("the app has not started"))?;
    // Safety: both pointers come from the running activity and live as long
    // as the process; the activity reference is global and is not freed here
    // (a JObject does not delete its reference when dropped).
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }?;
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
    let mut env = vm.attach_current_thread()?;
    let out = f(&mut env, &activity);
    if out.is_err() && env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    Ok(out?)
}

/// `MainActivity.picked(byte[] data, String error)`: the picker's answer.
extern "system" fn picked<'l>(mut env: JNIEnv<'l>, _this: JObject<'l>, data: JByteArray<'l>, error: JString<'l>) {
    let answer: Answer = if !error.is_null() {
        let text: String = env.get_string(&error).map(Into::into).unwrap_or_else(|_| "the picture could not be read".into());
        Some(Err(anyhow!(text)))
    } else if data.is_null() {
        None
    } else {
        Some(env.convert_byte_array(&data).map_err(|_| anyhow!("the picture could not be read")))
    };
    if let Some(tx) = WAITING.lock().unwrap().take() {
        let _ = tx.send(answer);
    }
}
