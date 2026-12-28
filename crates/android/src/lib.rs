//! Where Android starts the app. Empty on other systems.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: android_activity::AndroidApp) {
    r7zfm_lib::android(app);
}
