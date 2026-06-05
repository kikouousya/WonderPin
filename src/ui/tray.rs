#![allow(unsafe_op_in_unsafe_fn)]

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_SETVERSION, NOTIFYICON_VERSION_4,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, MENU_ITEM_FLAGS, MF_STRING, MSG,
    PM_REMOVE, PeekMessageW, RegisterClassW, SetForegroundWindow, TPM_RIGHTBUTTON, TrackPopupMenu,
    TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_COMMAND, WM_CONTEXTMENU,
    WM_DESTROY, WM_LBUTTONDBLCLK, WM_RBUTTONUP, WNDCLASSW,
};
use windows::core::w;

use crate::utils::localize::t;

const TRAY_CALLBACK_MSG: u32 = WM_APP + 1;

const CMD_SHOW_STATUS: usize = 1001;
const CMD_PASTE_CLIPBOARD: usize = 1002;
const CMD_SHOW_ALL_HIDDEN: usize = 1003;
const CMD_TOGGLE_SOLO: usize = 1004;
const CMD_SAVE_LAYOUT: usize = 1005;
const CMD_DESTROY_ALL: usize = 1006;
const CMD_OPEN_SETTINGS: usize = 1007;
const CMD_CREATE_BOARD: usize = 1008;
const CMD_SHOW_UNPOSTED: usize = 1009;
const CMD_EXIT: usize = 1099;

static QUEUE: OnceLock<Mutex<VecDeque<TrayCommand>>> = OnceLock::new();
static EXIT_REQUESTED: AtomicBool = AtomicBool::new(false);

fn queue() -> &'static Mutex<VecDeque<TrayCommand>> {
    QUEUE.get_or_init(|| Mutex::new(VecDeque::new()))
}

pub fn set_language(lang: &str) {
    crate::utils::localize::set_lang(lang);
}

fn push(cmd: TrayCommand) {
    if let Ok(mut q) = queue().lock() {
        q.push_back(cmd);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowStatus,
    PasteFromClipboard,
    ShowAllHidden,
    ToggleSolo,
    SaveLayout,
    DestroyAllStickers,
    OpenSettings,
    CreateBoard,
    ShowUnposted,
    StartCapture,
    OpenFolderTree,
    ToggleLayout,
    Exit,
}

pub struct TrayIcon {
    hwnd: HWND,
    nid: NOTIFYICONDATAW,
}

impl TrayIcon {
    pub fn create() -> io::Result<Self> {
        unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(tray_wndproc),
                lpszClassName: w!("WonderPinTrayClass"),
                ..Default::default()
            };
            let _ = RegisterClassW(&class);

            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("WonderPinTrayClass"),
                w!("WonderPinTrayHost"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
            .map_err(|err| io::Error::other(format!("CreateWindowExW failed: {err}")))?;

            let mut nid = NOTIFYICONDATAW::default();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = 1;
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = TRAY_CALLBACK_MSG;
            nid.hIcon = crate::utils::app_icon::load_tray_hicon();
            copy_wide(&mut nid.szTip, "WonderPin");

            if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                return Err(io::Error::other("Shell_NotifyIconW(NIM_ADD) failed"));
            }
            nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &nid);

            Ok(Self { hwnd, nid })
        }
    }

    pub fn pump_messages(&self) -> bool {
        if EXIT_REQUESTED.load(Ordering::Relaxed) {
            return false;
        }

        unsafe {
            let mut msg = MSG::default();
            // Only consume tray window messages. WM_HOTKEY remains available for hotkey polling.
            while PeekMessageW(&mut msg, Some(self.hwnd), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
            }
        }
        !EXIT_REQUESTED.load(Ordering::Relaxed)
    }

    pub fn poll_commands(&self) -> Vec<TrayCommand> {
        if let Ok(mut q) = queue().lock() {
            q.drain(..).collect()
        } else {
            Vec::new()
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.nid);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        TRAY_CALLBACK_MSG => {
            // With NOTIFYICON_VERSION_4, lParam packs notification code in LOWORD.
            let mouse_msg = (lparam.0 as u32) & 0xffff;
            if mouse_msg == WM_RBUTTONUP || mouse_msg == WM_CONTEXTMENU {
                let _ = show_popup_menu(hwnd);
            } else if mouse_msg == WM_LBUTTONDBLCLK {
                push(TrayCommand::ShowStatus);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd_id = wparam.0 & 0xffff;
            match cmd_id {
                CMD_SHOW_STATUS => push(TrayCommand::ShowStatus),
                CMD_PASTE_CLIPBOARD => push(TrayCommand::PasteFromClipboard),
                CMD_SHOW_ALL_HIDDEN => push(TrayCommand::ShowAllHidden),
                CMD_TOGGLE_SOLO => push(TrayCommand::ToggleSolo),
                CMD_SAVE_LAYOUT => push(TrayCommand::SaveLayout),
                CMD_DESTROY_ALL => push(TrayCommand::DestroyAllStickers),
                CMD_OPEN_SETTINGS => push(TrayCommand::OpenSettings),
                CMD_CREATE_BOARD => push(TrayCommand::CreateBoard),
                CMD_SHOW_UNPOSTED => push(TrayCommand::ShowUnposted),
                CMD_EXIT => {
                    push(TrayCommand::Exit);
                    EXIT_REQUESTED.store(true, Ordering::Relaxed);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            EXIT_REQUESTED.store(true, Ordering::Relaxed);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn show_popup_menu(hwnd: HWND) -> io::Result<()> {
    let menu = CreatePopupMenu().map_err(|err| io::Error::other(err.to_string()))?;
    // let s1 = t("tray.show_status", None);
    let s2 = t("tray.paste_clipboard", None);
    let s3 = t("tray.show_all_hidden", None);
    // let s4 = t("tray.toggle_solo", None);
    // let s5 = t("tray.save_layout", None);
    let s6 = t("tray.destroy_all", None);
    let s7 = t("tray.settings", None);
    // let s8 = t("tray.create_board", None);
    // let s9a = t("tray.show_unposted", None);
    let s9 = t("tray.exit", None);

    // append_menu(menu, CMD_SHOW_STATUS, &s1)?;
    append_menu(menu, CMD_PASTE_CLIPBOARD, &s2)?;
    append_menu(menu, CMD_SHOW_ALL_HIDDEN, &s3)?;
    // append_menu(menu, CMD_TOGGLE_SOLO, &s4)?;
    // append_menu(menu, CMD_SAVE_LAYOUT, &s5)?;
    append_menu(menu, CMD_DESTROY_ALL, &s6)?;
    append_menu(menu, CMD_OPEN_SETTINGS, &s7)?;
    // append_menu(menu, CMD_CREATE_BOARD, &s8)?;
    // append_menu(menu, CMD_SHOW_UNPOSTED, &s9a)?;
    append_menu(menu, CMD_EXIT, &s9)?;

    let mut pt = POINT::default();
    GetCursorPos(&mut pt).map_err(|err| io::Error::other(err.to_string()))?;
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, pt.x, pt.y, None, hwnd, None);
    DestroyMenu(menu).map_err(|err| io::Error::other(err.to_string()))?;

    Ok(())
}

unsafe fn append_menu(menu: windows::Win32::UI::WindowsAndMessaging::HMENU, id: usize, text: &str) -> io::Result<()> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    AppendMenuW(menu, MENU_ITEM_FLAGS(MF_STRING.0), id, windows::core::PCWSTR(wide.as_ptr()))
        .map_err(|err| io::Error::other(err.to_string()))
}

fn copy_wide(dst: &mut [u16], text: &str) {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    if wide.len() >= dst.len() {
        wide.truncate(dst.len() - 1);
    }
    for (i, c) in wide.iter().enumerate() {
        dst[i] = *c;
    }
    dst[wide.len()] = 0;
}
