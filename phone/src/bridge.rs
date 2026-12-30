//! What Kotlin and Swift call.

#[cfg(target_os = "android")]
mod android {
    use crate::Phone;
    use jni::JNIEnv;
    use jni::objects::{JClass, JString};
    use jni::sys::{jint, jlong, jstring};
    use serde_json::{Value, json};
    use std::fs::File;
    use std::os::fd::{FromRawFd, IntoRawFd};
    use std::sync::OnceLock;
    use std::time::Duration;

    static PHONE: OnceLock<Phone> = OnceLock::new();

    fn read(env: &mut JNIEnv, s: &JString) -> String {
        env.get_string(s).map(Into::into).unwrap_or_default()
    }

    fn give(env: &JNIEnv, v: &Value) -> jstring {
        env.new_string(v.to_string()).map_or(std::ptr::null_mut(), |s| s.into_raw())
    }

    fn failed(e: &dyn std::fmt::Display) -> Value {
        json!({ "error": e.to_string() })
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_io_github_toren_1linux_connect_Engine_start(mut env: JNIEnv, _: JClass, cfg: JString) -> jstring {
        let v = match PHONE.get() {
            Some(_) => json!({}),
            None => match serde_json::from_str(&read(&mut env, &cfg)).map_err(Into::into).and_then(|c| Phone::start(&c)) {
                Ok(p) => {
                    let _ = PHONE.set(p);
                    json!({})
                }
                Err(e) => failed(&format!("{e:#}")),
            },
        };
        give(&env, &v)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_io_github_toren_1linux_connect_Engine_ask(mut env: JNIEnv, _: JClass, q: JString) -> jstring {
        let v = match (PHONE.get(), serde_json::from_str(&read(&mut env, &q))) {
            (Some(p), Ok(q)) => p.ask(&q),
            (None, _) => failed(&"not started"),
            (_, Err(e)) => failed(&e),
        };
        give(&env, &v)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_io_github_toren_1linux_connect_Engine_next(env: JNIEnv, _: JClass) -> jstring {
        match PHONE.get().and_then(|p| p.next(Duration::from_secs(60))) {
            Some(v) => give(&env, &v),
            None => std::ptr::null_mut(),
        }
    }

    /// Takes over the file descriptor.
    #[unsafe(no_mangle)]
    pub extern "system" fn Java_io_github_toren_1linux_connect_Engine_sendFile(mut env: JNIEnv, _: JClass, id: JString, fd: jint, name: JString, size: jlong) -> jstring {
        // SAFETY: the app detached it and does not use it again
        let file = unsafe { File::from_raw_fd(fd) };
        let (id, name) = (read(&mut env, &id), read(&mut env, &name));
        let v = match PHONE.get().map(|p| p.send_file(&id, file, &name, size.max(0) as u64)) {
            Some(Ok(())) => json!({}),
            Some(Err(e)) => failed(&format!("{e:#}")),
            None => failed(&"not started"),
        };
        give(&env, &v)
    }

    /// The file descriptor of the pictures, as {"fd": 5}, or why there are none.
    #[unsafe(no_mangle)]
    pub extern "system" fn Java_io_github_toren_1linux_connect_Engine_screen(mut env: JNIEnv, _: JClass, id: JString, size: JString) -> jstring {
        let (id, size) = (read(&mut env, &id), read(&mut env, &size));
        let v = match (PHONE.get(), serde_json::from_str(&size)) {
            (Some(p), Ok(size)) => p.screen(&id, &size).map_or_else(|e| failed(&format!("{e:#}")), |fd| json!({ "fd": fd.into_raw_fd() })),
            _ => failed(&"not started"),
        };
        give(&env, &v)
    }

    /// A file descriptor to copy a Bluetooth connection to and from, or -1.
    #[unsafe(no_mangle)]
    pub extern "system" fn Java_io_github_toren_1linux_connect_Engine_bluetooth(mut env: JNIEnv, _: JClass, address: JString) -> jint {
        let address = read(&mut env, &address);
        PHONE.get().and_then(|p| p.bluetooth(&address).ok()).map_or(-1, IntoRawFd::into_raw_fd)
    }
}

#[cfg(target_vendor = "apple")]
mod apple {
    use crate::Phone;
    use serde_json::{Value, json};
    use std::ffi::{CStr, CString, c_char};
    use std::sync::OnceLock;
    use std::time::Duration;

    static PHONE: OnceLock<Phone> = OnceLock::new();

    fn read(s: *const c_char) -> String {
        if s.is_null() {
            return String::new();
        }
        // SAFETY: Swift passes a string that ends with a zero and lives through the call
        unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned()
    }

    fn give(v: &Value) -> *mut c_char {
        CString::new(v.to_string()).map_or(std::ptr::null_mut(), CString::into_raw)
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn toren_start(cfg: *const c_char) -> *mut c_char {
        if PHONE.get().is_some() {
            return give(&json!({}));
        }
        match serde_json::from_str(&read(cfg)).map_err(Into::into).and_then(|c| Phone::start(&c)) {
            Ok(p) => {
                let _ = PHONE.set(p);
                give(&json!({}))
            }
            Err(e) => give(&json!({ "error": format!("{e:#}") })),
        }
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn toren_ask(q: *const c_char) -> *mut c_char {
        match (PHONE.get(), serde_json::from_str(&read(q))) {
            (Some(p), Ok(q)) => give(&p.ask(&q)),
            _ => give(&json!({ "error": "not started" })),
        }
    }

    /// Null when nothing happened for a while.
    #[unsafe(no_mangle)]
    pub extern "C" fn toren_next() -> *mut c_char {
        PHONE.get().and_then(|p| p.next(Duration::from_secs(60))).map_or(std::ptr::null_mut(), |v| give(&v))
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn toren_send_file(id: *const c_char, path: *const c_char, name: *const c_char) -> *mut c_char {
        let send = || -> anyhow::Result<()> {
            let file = std::fs::File::open(read(path))?;
            let size = file.metadata()?.len();
            PHONE.get().ok_or_else(|| anyhow::anyhow!("not started"))?.send_file(&read(id), file, &read(name), size)
        };
        give(&send().map_or_else(|e| json!({ "error": format!("{e:#}") }), |()| json!({})))
    }

    /// Give back a string that one of these returned.
    #[unsafe(no_mangle)]
    pub extern "C" fn toren_free(s: *mut c_char) {
        if !s.is_null() {
            // SAFETY: it came from `give` and is given back once
            drop(unsafe { CString::from_raw(s) });
        }
    }
}
