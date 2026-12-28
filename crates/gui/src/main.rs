#![cfg_attr(windows, windows_subsystem = "windows")]
//! r7zfm: file manager for archives.
fn main() -> std::process::ExitCode {
    r7zfm_lib::desktop()
}
