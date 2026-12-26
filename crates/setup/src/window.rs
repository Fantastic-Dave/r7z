//! The installer's window, of Windows' own controls.
use crate::place::{self, Wish};
use std::cell::RefCell;
use std::path::PathBuf;
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub fn say(s: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(s), w!("r7z setup"), MB_OK | MB_ICONINFORMATION) };
}
pub fn sure(s: &str) -> bool {
    unsafe { MessageBoxW(None, &HSTRING::from(s), w!("r7z"), MB_YESNO | MB_ICONQUESTION) == IDYES }
}
const PROGRESS: u32 = WM_APP + 1;
const END: u32 = WM_APP + 2;
const PATH: usize = 10;
const BROWSE: usize = 11;
const CHECKS: usize = 20;
const GO: usize = 1; // Enter
const CLOSE: usize = 2; // Escape
const DEFAULTS: usize = 30;

struct State {
    dir: HWND,
    browse: HWND,
    checks: [HWND; 5],
    bar: HWND,
    text: HWND,
    go: HWND,
    close: HWND,
    defaults: HWND,
    fonts: [HFONT; 2],
    busy: bool,
    done: bool,
}
thread_local!(static S: RefCell<Option<State>> = const { RefCell::new(None) });
fn wide(s: &str) -> HSTRING {
    HSTRING::from(s)
}
unsafe fn set(h: HWND, s: &str) {
    let _ = SetWindowTextW(h, &wide(s));
}
unsafe fn show_if(h: HWND, on: bool) {
    let _ = ShowWindow(h, if on { SW_SHOW } else { SW_HIDE });
}
unsafe fn text_of(h: HWND) -> String {
    let mut b = vec![0u16; GetWindowTextLengthW(h) as usize + 1];
    let n = GetWindowTextW(h, &mut b);
    String::from_utf16_lossy(&b[..n as usize])
}
unsafe fn checked(h: HWND) -> bool {
    SendMessageW(h, BM_GETCHECK, None, None).0 == 1
}
pub fn show(dir: Option<PathBuf>) -> i32 {
    let had = place::present().is_some();
    let w = Wish::now(dir);
    match unsafe { build(&w, had) } {
        Ok(()) => 0,
        Err(e) => {
            say(&e.message());
            1
        }
    }
}
unsafe fn build(w: &Wish, had: bool) -> windows::core::Result<()> {
    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let inst: HINSTANCE = GetModuleHandleW(None)?.into();
    let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_PROGRESS_CLASS | ICC_STANDARD_CLASSES });
    let dpi = GetDpiForSystem().max(96) as i32;
    let z = |v: i32| v * dpi / 96;
    // The number winresource gives the icon.
    #[allow(clippy::manual_dangling_ptr)]
    let icon = LoadIconW(Some(inst), PCWSTR(1 as _)).unwrap_or_default();
    let c = WNDCLASSW { lpfnWndProc: Some(event), hInstance: inst, hIcon: icon, hCursor: LoadCursorW(None, IDC_ARROW)?, hbrBackground: GetSysColorBrush(COLOR_WINDOW), lpszClassName: w!("r7zSetup"), ..Default::default() };
    RegisterClassW(&c);
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
    let mut r = RECT { left: 0, top: 0, right: z(500), bottom: z(408) };
    let _ = AdjustWindowRect(&mut r, style, false);
    let (cx, cy) = (r.right - r.left, r.bottom - r.top);
    let (x, y) = ((GetSystemMetrics(SM_CXSCREEN) - cx) / 2, (GetSystemMetrics(SM_CYSCREEN) - cy) / 2);
    let win = CreateWindowExW(Default::default(), w!("r7zSetup"), w!("r7z setup"), style, x, y, cx, cy, None, None, Some(inst), None)?;
    let font = |pt: i32, face: PCWSTR| CreateFontW(-pt * dpi / 72, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, face);
    let fonts = [font(9, w!("Segoe UI")), font(17, w!("Segoe UI"))];
    let make = |class: PCWSTR, s: &str, st: u32, id: usize, q: [i32; 4], f: HFONT| -> windows::core::Result<HWND> {
        let h = CreateWindowExW(if class == WC_EDITW { WS_EX_CLIENTEDGE } else { Default::default() }, class, &wide(s), WS_CHILD | WS_VISIBLE | WINDOW_STYLE(st), z(q[0]), z(q[1]), z(q[2]), z(q[3]), Some(win), Some(HMENU(id as _)), Some(inst), None)?;
        SendMessageW(h, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(1)));
        Ok(h)
    };
    let tab = WS_TABSTOP.0;
    let label = |s: &str, q, f| make(WC_STATICW, s, 0, 0, q, f);
    label(if had { "Update r7z" } else { "Install r7z" }, [24, 16, 450, 34], fonts[1])?;
    label(&format!("Version {}, for you only. No administrator rights are needed.", env!("CARGO_PKG_VERSION")), [24, 52, 450, 20], fonts[0])?;
    label("Folder", [24, 86, 200, 18], fonts[0])?;
    let dir = make(WC_EDITW, &w.dir.display().to_string(), tab | ES_AUTOHSCROLL as u32, PATH, [24, 106, 358, 25], fonts[0])?;
    let browse = make(WC_BUTTONW, "Browse...", tab, BROWSE, [390, 105, 86, 27], fonts[0])?;
    let mut checks = [HWND::default(); 5];
    let list = [
        ("Shortcut in the Start menu", w.start),
        ("Shortcut on the desktop", w.desk),
        ("Entries in Explorer's right-click menu", w.menu),
        ("Offer r7z for archives (you confirm this in Windows' Default apps)", w.types),
        ("Use r7z from any command line (adds it to your PATH)", w.path),
    ];
    for (i, (s, on)) in list.iter().enumerate() {
        checks[i] = make(WC_BUTTONW, s, tab | BS_AUTOCHECKBOX as u32, CHECKS + i, [24, 150 + 27 * i as i32, 450, 22], fonts[0])?;
        SendMessageW(checks[i], BM_SETCHECK, Some(WPARAM(*on as usize)), None);
    }
    let text = label("", [24, 294, 452, 36], fonts[0])?;
    let bar = make(PROGRESS_CLASSW, "", 0, 0, [24, 334, 452, 14], fonts[0])?;
    show_if(bar, false);
    let defaults = make(WC_BUTTONW, "Choose default apps", tab, DEFAULTS, [24, 364, 150, 30], fonts[0])?;
    show_if(defaults, false);
    let go = make(WC_BUTTONW, if had { "Update" } else { "Install" }, tab | BS_DEFPUSHBUTTON as u32, GO, [268, 364, 100, 30], fonts[0])?;
    let close = make(WC_BUTTONW, "Cancel", tab, CLOSE, [376, 364, 100, 30], fonts[0])?;
    S.with(|s| *s.borrow_mut() = Some(State { dir, browse, checks, bar, text, go, close, defaults, fonts, busy: false, done: false }));
    let _ = ShowWindow(win, SW_SHOWNORMAL);
    let _ = SetFocus(Some(go));
    let mut m = MSG::default();
    while GetMessageW(&mut m, None, 0, 0).as_bool() {
        if !IsDialogMessageW(win, &m).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    Ok(())
}
/// Reads the state and lets go of it at once: the calls that follow come
/// back into `event`.
fn look<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    S.with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.as_mut().map(f)))
}
unsafe extern "system" fn event(win: HWND, m: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    match m {
        WM_COMMAND => {
            let Some((busy, done)) = look(|s| (s.busy, s.done)) else { return LRESULT(0) };
            // Of buttons only their being pressed.
            if (a.0 >> 16) != BN_CLICKED as usize {
                return LRESULT(0);
            }
            match a.0 & 0xFFFF {
                BROWSE if !busy => browse(win),
                GO if done => {
                    if let Some(d) = look(|s| s.dir) {
                        place::open(&PathBuf::from(text_of(d)).join("r7zfm.exe").display().to_string(), "");
                    }
                    let _ = DestroyWindow(win);
                }
                GO if !busy => start(win),
                CLOSE if !busy => {
                    let _ = DestroyWindow(win);
                }
                DEFAULTS => place::open("ms-settings:defaultapps?registeredAppUser=r7z", ""),
                _ => {}
            }
            LRESULT(0)
        }
        // White behind the labels and boxes, as the window is.
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize),
        PROGRESS => {
            if let Some(h) = look(|s| s.bar) {
                SendMessageW(h, PBM_SETPOS, Some(a), None);
            }
            LRESULT(0)
        }
        END => {
            let r = *Box::from_raw(b.0 as *mut Result<(), String>);
            end(r);
            LRESULT(0)
        }
        WM_CLOSE => {
            if look(|s| s.busy) != Some(true) {
                let _ = DestroyWindow(win);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Some(s) = S.with(|s| s.borrow_mut().take()) {
                for f in s.fonts {
                    let _ = DeleteObject(f.into());
                }
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(win, m, a, b),
    }
}
unsafe fn browse(win: HWND) {
    let Ok(d) = CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) else { return };
    let _ = d.SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);
    if d.Show(Some(win)).is_err() {
        return;
    }
    let Ok(p) = d.GetResult().and_then(|i| i.GetDisplayName(SIGDN_FILESYSPATH)) else { return };
    let PWSTR(raw) = p;
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(raw as _));
    // In a folder of its own, unless it is there already.
    let mut q = PathBuf::from(s);
    if !q.file_name().is_some_and(|n| n.eq_ignore_ascii_case("r7z")) && !q.join("r7zfm.exe").is_file() {
        q.push("r7z");
    }
    if let Some(h) = look(|s| s.dir) {
        set(h, &q.display().to_string());
    }
}
unsafe fn enable(on: bool) {
    let Some(v) = look(|s| {
        s.busy = !on;
        [&[s.dir, s.browse, s.go, s.close][..], &s.checks].concat()
    }) else {
        return;
    };
    for h in v {
        let _ = EnableWindow(h, on);
    }
}
unsafe fn start(win: HWND) {
    let Some((dir, c, bar, text)) = look(|s| (s.dir, s.checks, s.bar, s.text)) else { return };
    let w = Wish { dir: PathBuf::from(text_of(dir).trim().trim_matches('"')), start: checked(c[0]), desk: checked(c[1]), menu: checked(c[2]), types: checked(c[3]), path: checked(c[4]) };
    enable(false);
    SendMessageW(bar, PBM_SETPOS, Some(WPARAM(0)), None);
    show_if(bar, true);
    set(text, "Installing...");
    let to = win.0 as usize;
    std::thread::spawn(move || {
        let win = HWND(to as _);
        let mut last = 101;
        // A mistake in the code must not leave the window waiting for ever.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            place::install(&w, &mut |n| {
                if n != last {
                    last = n;
                    let _ = PostMessageW(Some(win), PROGRESS, WPARAM(n as usize), LPARAM(0));
                }
            })
        }))
        .unwrap_or_else(|_| Err("The installer failed.".into()));
        let _ = PostMessageW(Some(win), END, WPARAM(0), LPARAM(Box::into_raw(Box::new(r)) as isize));
    });
}
unsafe fn end(r: Result<(), String>) {
    enable(true);
    let Some((text, bar, go, close, defaults, types)) = look(|s| {
        s.done = r.is_ok();
        (s.text, s.bar, s.go, s.close, s.defaults, s.checks[3])
    }) else {
        return;
    };
    show_if(bar, false);
    match r {
        Err(e) => {
            set(text, "");
            say(&e);
        }
        Ok(()) => {
            let t = checked(types);
            set(text, if t { "r7z is installed. To have archives open with it, press Choose default apps and pick r7z there." } else { "r7z is installed." });
            set(go, "Open r7z");
            set(close, "Close");
            show_if(defaults, t);
            if let Some(v) = look(|s| [&[s.dir, s.browse][..], &s.checks].concat()) {
                for h in v {
                    let _ = EnableWindow(h, false);
                }
            }
            let _ = SetFocus(Some(go));
        }
    }
}
