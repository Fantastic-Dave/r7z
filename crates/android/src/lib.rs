//! Where Android starts the app. Empty on other systems.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: android_activity::AndroidApp) {
    r7zfm_lib::android(app);
}
/// `Main.nudge()` of the Java side.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_fantasticdave_r7z_Main_nudge(_: *mut std::ffi::c_void, _: *mut std::ffi::c_void) {
    r7zfm_lib::nudge();
}
