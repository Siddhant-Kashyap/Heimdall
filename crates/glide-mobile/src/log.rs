//! Rust's log messages, in Android's log. Never contains what the user says.
//! More detail for debugging: `adb shell setprop debug.glide.log "info,iroh=debug"`, then restart the app.

#[cfg(target_os = "android")]
pub fn start() {
    use std::ffi::{c_char, c_int, CString};
    use std::sync::Once;

    #[link(name = "log")]
    extern "C" {
        fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }
    extern "C" {
        fn __system_property_get(name: *const c_char, value: *mut c_char) -> c_int;
    }

    struct Logcat;
    impl std::io::Write for Logcat {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            if let Ok(t) = CString::new(String::from_utf8_lossy(b).trim_end().replace('\0', "")) {
                unsafe { __android_log_write(4, c"glide-core".as_ptr(), t.as_ptr()) };
            }
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let mut v = [0u8; 92]; // PROP_VALUE_MAX
        let n = unsafe { __system_property_get(c"debug.glide.log".as_ptr(), v.as_mut_ptr().cast()) };
        let want = std::str::from_utf8(&v[..n.clamp(0, 91) as usize]).unwrap_or("");
        let filter = tracing_subscriber::EnvFilter::new(if want.is_empty() { "warn,iroh=error,noq=error,glide_link=info" } else { want });
        let _ = tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false).without_time().with_writer(|| Logcat).try_init();
    });
}

#[cfg(not(target_os = "android"))]
pub fn start() {}
