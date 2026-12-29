//! Native UI Window & Application Host strictly implementing `DESIGN.md` ("Native").
//!
//! Architecture for ultra-low background footprint:
//! - A tiny invisible message window (`MchoseA7V2HostWindow`) stays resident at ~2–4 MB RAM,
//!   owning the 4K system tray icon, `BatteryMonitor`, `AppSettings`, and async worker channels.
//! - The Direct2D 1.1 / DirectWrite main UI window (`MchoseA7V2MainWindow`) is created ON DEMAND
//!   when opened and completely destroyed (`DestroyWindow`) when closed to tray, freeing 100% of
//!   GPU render targets and trimming the process working set 600 ms later.

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::{mpsc, Once};
use std::thread;
use std::time::Instant;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_POINT_2F;
use windows::Win32::Graphics::Direct2D::{ID2D1RenderTarget, D2D1_ELLIPSE};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MonitorFromRect,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, VK_BACK, VK_ESCAPE, VK_RETURN,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos,
    GetMessageW, GetWindowRect, KillTimer, LoadCursorW, LoadIconW, PostMessageW,
    PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow, SetTimer,
    SetWindowPos, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW, HTCAPTION, HTCLIENT,
    IDC_ARROW, IDC_HAND, IDI_APPLICATION, MSG, SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOW,
    WM_CHAR, WM_CLOSE, WM_DESTROY, WM_DEVICECHANGE, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_NCLBUTTONDBLCLK, WM_NCHITTEST, WM_PAINT, WM_POWERBROADCAST, WM_RBUTTONUP, WM_SETCURSOR,
    WM_SETTINGCHANGE, WM_SIZE, WM_TIMER, WNDCLASSW, WS_CLIPCHILDREN, WS_POPUP,
};

use crate::autostart;
use crate::hid::battery::{BatteryInfo, ConnectionMode};
use crate::hid::config::{
    rate_index_from_hz, read_mouse_config, set_dpi, set_rate, MouseConfig, RATE_HZ,
};
use crate::logging::{app_log, local_date_now, trim_working_set, APP_NAME, APP_VERSION};
use crate::monitor::{BatteryMonitor, LowBatteryAlertState, WM_APP_BATTERY_UPDATED};
use crate::settings::AppSettings;
use crate::single_instance::{wake_message_id, HOST_WINDOW_CLASS_WIDE};
use crate::tray::{
    show_popup_menu, TrayController, TRAY_CMD_EXIT, TRAY_CMD_OPEN, TRAY_CMD_REFRESH,
    WM_TRAY_COMMAND, WM_TRAY_ICON,
};
use crate::ui::changelog::RECENT_CHANGES;
use crate::ui::d2d::{D2dEngine, RectF, TextAlign};
use crate::ui::icons::{draw_icon, IconKind};
use crate::ui::tokens::{motion, radius, spacing, typography, ColorToken, NativePalette};
use crate::updater::{check_for_updates, UpdateInfo};

const MAIN_WINDOW_CLASS: PCWSTR = w!("MchoseA7V2NativeMainWindow");

const WM_APP_ASYNC_DONE: u32 = 0x8000 + 30;

const TIMER_ANIM: usize = 101;
const TIMER_TRIM_MEM: usize = 102;
const TIMER_WAKE_REFRESH: usize = 103;

const PBT_APMRESUMESUSPEND: usize = 0x0007;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;

const DPI_PRESETS_ROW1: [i32; 6] = [400, 800, 1200, 1600, 2400, 3200];
const DPI_PRESETS_ROW2: [i32; 5] = [6400, 12000, 26000, 32000, 42000];
const ALERT_THRESHOLDS: [i32; 7] = [10, 15, 20, 25, 30, 40, 50];
const REFRESH_INTERVALS: [u32; 3] = [15, 30, 90];

pub struct LaunchOptions {
    pub start_minimized: bool,
    pub initial_page: usize,
    pub narrow: bool,
    pub open_about: bool,
    pub theme_override: Option<String>,
}

enum AsyncMsg {
    UpdateChecked(UpdateInfo),
    MouseRead {
        mode: ConnectionMode,
        cfg: MouseConfig,
    },
    DpiWritten {
        stages: [i32; 6],
        active_idx: usize,
        res: Result<(), String>,
    },
    RateWritten {
        rate_idx: usize,
        res: Result<(), String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UiAction {
    CloseToTray,
    SelectTab(usize),
    RefreshBattery,
    SetRefreshInterval(u32),
    JumpToAlertSettings,
    SyncMouseConfig,
    SelectDpiStage(usize),
    SelectDpiPreset(i32),
    StepCustomDpi(i32),
    FocusCustomDpiInput,
    WriteDpi,
    SelectPollingRate(usize),
    WritePollingRate,
    SetThemeMode(usize),
    ToggleAutoStart,
    ToggleTrayPercent,
    ToggleLowBatteryAlert,
    SetAlertThreshold(i32),
    ToggleCheckUpdates,
    OpenAboutSheet,
    CloseAboutSheet,
    OpenReleaseUrl,
    ExitApplication,
}

#[derive(Clone, Copy)]
struct HitZone {
    rect: RectF,
    action: UiAction,
}

struct MouseStudioState {
    stages_text: [String; 6],
    active_dpi_index: usize,
    rate_index: usize,
    known_usb_dpi_idx: Option<usize>,
    known_wireless_dpi_idx: Option<usize>,
    synced_mode: Option<ConnectionMode>,
    loaded: bool,
    busy: bool,
    editing_custom: bool,
    status: String,
    status_is_error: bool,
}

impl MouseStudioState {
    fn from_settings(s: &AppSettings) -> Self {
        Self {
            stages_text: std::array::from_fn(|i| s.dpi_stages[i].to_string()),
            active_dpi_index: s.active_dpi_index.min(5),
            rate_index: rate_index_from_hz(s.rate_hz),
            known_usb_dpi_idx: None,
            known_wireless_dpi_idx: None,
            synced_mode: None,
            loaded: false,
            busy: false,
            editing_custom: false,
            status: "从板载内存同步 6 档 DPI、当前档位与回报率".to_string(),
            status_is_error: false,
        }
    }

    fn stage_val(&self, idx: usize) -> i32 {
        self.stages_text[idx.min(5)]
            .trim()
            .parse::<i32>()
            .unwrap_or(800)
    }

    fn set_stage_val(&mut self, idx: usize, val: i32) {
        let aligned = (((val.clamp(100, 42000) + 5) / 10) * 10).clamp(100, 42000);
        self.stages_text[idx.min(5)] = aligned.to_string();
    }
}

struct AppState {
    host_hwnd: HWND,
    main_hwnd: Option<HWND>,
    saved_window_rect: Option<RECT>,
    narrow_default: bool,

    settings: AppSettings,
    monitor: BatteryMonitor,
    tray: Option<TrayController>,
    alert_state: LowBatteryAlertState,
    battery: BatteryInfo,
    update_info: UpdateInfo,
    mouse_ui: MouseStudioState,

    async_tx: mpsc::Sender<AsyncMsg>,
    async_rx: mpsc::Receiver<AsyncMsg>,
    wake_msg_id: u32,
    taskbar_created_msg_id: u32,
    last_tray_open_at: Option<Instant>,

    // UI state (lightweight scalars kept across tray close/reopen; D2dEngine destroyed on close!)
    d2d: Option<D2dEngine>,
    active_tab: usize,
    tab_pill_pos: f32,
    display_figure: f32,
    sheet_open: bool,
    sheet_progress: f32,
    scroll_y: [f32; 3],
    max_scroll_y: [f32; 3],
    sheet_scroll_y: f32,
    sheet_max_scroll_y: f32,

    hit_zones: Vec<HitZone>,
    hovered_action: Option<UiAction>,
    pressed_action: Option<UiAction>,
    anim_running: bool,
    started_at: Instant,
    last_anim_tick: Instant,
}

thread_local! {
    static APP_STATE: RefCell<Option<Rc<RefCell<AppState>>>> = const { RefCell::new(None) };
}

static REGISTER_CLASSES: Once = Once::new();

pub fn run_app(opts: LaunchOptions) -> i32 {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let mut settings = AppSettings::load();
    if let Some(ov) = &opts.theme_override {
        if matches!(ov.as_str(), "light" | "dark" | "system") {
            settings.theme_mode = ov.clone();
        }
    }
    // Bidirectional registry autostart sync (matching installer checkbox & exe path updates)
    if settings.auto_start {
        autostart::set_enabled(true);
        app_log("开机自启已刷新为当前程序路径");
    } else if autostart::is_enabled() {
        settings.auto_start = true;
        settings.save();
        app_log("检测到安装向导已配置开机自启，已同步至设置");
    }

    let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    REGISTER_CLASSES.call_once(|| unsafe {
        let host_wc = WNDCLASSW {
            lpfnWndProc: Some(host_wndproc),
            hInstance: hinst.into(),
            lpszClassName: HOST_WINDOW_CLASS_WIDE,
            ..Default::default()
        };
        let _ = RegisterClassW(&host_wc);

        let app_icon = LoadIconW(hinst, PCWSTR(1 as *const u16))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
            .unwrap_or_default();

        let main_wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(main_wndproc),
            hInstance: hinst.into(),
            hIcon: app_icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: MAIN_WINDOW_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassW(&main_wc);
    });

    let host_hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            HOST_WINDOW_CLASS_WIDE,
            w!("MchoseA7V2Host"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            hinst,
            None,
        )
        .expect("创建后台消息宿主窗口失败")
    };

    let monitor = BatteryMonitor::new(settings.refresh_seconds, host_hwnd);
    let tray = match TrayController::new(host_hwnd) {
        Ok(t) => {
            app_log("4K 原生系统托盘已创建");
            Some(t)
        }
        Err(e) => {
            app_log(&format!("系统托盘创建失败: {e}"));
            None
        }
    };

    let (async_tx, async_rx) = mpsc::channel::<AsyncMsg>();
    let wake_msg_id = wake_message_id();
    let taskbar_created_msg_id = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let initial_tab = opts.initial_page.min(2);
    let now = Instant::now();

    let mouse_ui = MouseStudioState::from_settings(&settings);
    let check_updates_enabled = settings.check_updates;

    let rc_state = Rc::new(RefCell::new(AppState {
        host_hwnd,
        main_hwnd: None,
        saved_window_rect: None,
        narrow_default: opts.narrow,
        settings,
        monitor,
        tray,
        alert_state: LowBatteryAlertState::default(),
        battery: BatteryInfo::default(),
        update_info: UpdateInfo::default(),
        mouse_ui,
        async_tx: async_tx.clone(),
        async_rx,
        wake_msg_id,
        taskbar_created_msg_id,
        last_tray_open_at: None,
        d2d: None,
        active_tab: initial_tab,
        tab_pill_pos: initial_tab as f32,
        display_figure: 0.0,
        sheet_open: opts.open_about,
        sheet_progress: if opts.open_about { 1.0 } else { 0.0 },
        scroll_y: [0.0; 3],
        max_scroll_y: [0.0; 3],
        sheet_scroll_y: 0.0,
        sheet_max_scroll_y: 0.0,
        hit_zones: Vec::with_capacity(32),
        hovered_action: None,
        pressed_action: None,
        anim_running: false,
        started_at: now,
        last_anim_tick: now,
    }));

    APP_STATE.with(|cell| {
        *cell.borrow_mut() = Some(Rc::clone(&rc_state));
    });

    // Startup background update check
    if check_updates_enabled {
        let tx = async_tx.clone();
        let hwnd_raw = host_hwnd.0 as isize;
        let _ = thread::Builder::new()
            .name("mchose-updater".into())
            .spawn(move || {
                let info = check_for_updates(APP_VERSION);
                let _ = tx.send(AsyncMsg::UpdateChecked(info));
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_raw as *mut _),
                        WM_APP_ASYNC_DONE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            });
    }

    // Trigger initial mouse config read in background so home stamp & mouse page are ready
    spawn_mouse_read(&rc_state.borrow(), ConnectionMode::Unknown);

    if !opts.start_minimized {
        open_or_focus_main_window(&rc_state);
    } else {
        unsafe {
            let _ = SetTimer(host_hwnd, TIMER_TRIM_MEM, 900, None);
        }
    }

    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Clean teardown
    if let Ok(mut st) = rc_state.try_borrow_mut() {
        if let Some(mw) = st.main_hwnd.take() {
            unsafe {
                let _ = DestroyWindow(mw);
            }
        }
        st.d2d = None;
        st.tray = None;
        st.monitor.stop();
    }
    APP_STATE.with(|cell| {
        *cell.borrow_mut() = None;
    });
    unsafe {
        let _ = DestroyWindow(host_hwnd);
        CoUninitialize();
    }
    0
}

fn with_app<F: FnOnce(&Rc<RefCell<AppState>>) -> R, R>(f: F) -> Option<R> {
    APP_STATE.with(|cell| {
        let opt = cell.borrow().clone();
        opt.as_ref().map(f)
    })
}

fn spawn_mouse_read(st: &AppState, mode: ConnectionMode) {
    let tx = st.async_tx.clone();
    let hwnd_raw = st.host_hwnd.0 as isize;
    let _ = thread::Builder::new()
        .name("mchose-cfg-read".into())
        .spawn(move || {
            let cfg = read_mouse_config();
            let _ = tx.send(AsyncMsg::MouseRead { mode, cfg });
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_raw as *mut _),
                    WM_APP_ASYNC_DONE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
}

fn open_or_focus_main_window(rc: &Rc<RefCell<AppState>>) {
    let existing = rc.borrow().main_hwnd;
    if let Some(hwnd) = existing {
        unsafe {
            ensure_window_on_screen(hwnd);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
        }
        return;
    }

    let (saved_rect, narrow, is_dark, battery_pct, battery_ok) = {
        let st = rc.borrow();
        (
            st.saved_window_rect,
            st.narrow_default,
            st.settings.effective_dark(),
            st.battery.percent,
            st.battery.success,
        )
    };

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let dpi = GetDpiForSystem().max(96) as f32;
        let scale = dpi / 96.0;

        let (x, y, w, h) = if let Some(r) = saved_rect {
            (
                r.left,
                r.top,
                (r.right - r.left).max((420.0 * scale) as i32),
                (r.bottom - r.top).max((520.0 * scale) as i32),
            )
        } else {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let hmon = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let _ = GetMonitorInfoW(hmon, &mut mi);
            let work = mi.rcWork;
            let def_w = if narrow { 430.0 } else { 860.0 };
            let def_h = if narrow { 740.0 } else { 656.0 };
            let pw = ((def_w * scale).round() as i32).min((work.right - work.left - 32).max(400));
            let ph = ((def_h * scale).round() as i32).min((work.bottom - work.top - 32).max(520));
            let px = work.left + ((work.right - work.left) - pw) / 2;
            let py = work.top + ((work.bottom - work.top) - ph) / 2;
            (px, py, pw, ph)
        };

        let title_h = HSTRING::from(APP_NAME);
        let Ok(hwnd) = CreateWindowExW(
            Default::default(),
            MAIN_WINDOW_CLASS,
            &title_h,
            WS_POPUP | WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            None,
            None,
            hinst,
            None,
        ) else {
            app_log("创建主窗口失败");
            return;
        };

        apply_win11_window_attributes(hwnd, is_dark);
        ensure_window_on_screen(hwnd);

        {
            let mut st = rc.borrow_mut();
            let _ = KillTimer(st.host_hwnd, TIMER_TRIM_MEM);
            st.d2d = D2dEngine::new().ok();
            st.main_hwnd = Some(hwnd);
            st.hovered_action = None;
            st.pressed_action = None;
            if battery_ok && battery_pct >= 0 {
                st.display_figure = battery_pct as f32;
            }
        }

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        ensure_anim_timer(&mut rc.borrow_mut());
    }
}

fn close_main_window_to_tray(rc: &Rc<RefCell<AppState>>) {
    let hwnd_opt = {
        let mut st = rc.borrow_mut();
        st.editing_custom_blur();
        let hwnd = st.main_hwnd.take();
        if let Some(h) = hwnd {
            let mut r = RECT::default();
            unsafe {
                if GetWindowRect(h, &mut r).is_ok() && (r.right - r.left) > 100 {
                    st.saved_window_rect = Some(r);
                }
                if st.anim_running {
                    let _ = KillTimer(h, TIMER_ANIM);
                    st.anim_running = false;
                }
            }
        }
        // Release all Direct2D & WIC GPU surfaces immediately
        if let Some(mut d2d) = st.d2d.take() {
            d2d.discard_target();
        }
        st.hit_zones.clear();
        st.hovered_action = None;
        st.pressed_action = None;
        unsafe {
            let _ = SetTimer(st.host_hwnd, TIMER_TRIM_MEM, 600, None);
        }
        hwnd
    };

    if let Some(h) = hwnd_opt {
        unsafe {
            let _ = DestroyWindow(h);
        }
        app_log("主窗口已销毁并退回托盘（已释放 Direct2D 画布）");
    }
}

impl AppState {
    fn editing_custom_blur(&mut self) {
        if self.mouse_ui.editing_custom {
            self.mouse_ui.editing_custom = false;
            let idx = self.mouse_ui.active_dpi_index;
            let val = self.mouse_ui.stage_val(idx);
            self.mouse_ui.set_stage_val(idx, val);
        }
    }
}

unsafe fn apply_win11_window_attributes(hwnd: HWND, is_dark: bool) {
    let corner_pref = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &corner_pref as *const _ as *const c_void,
        std::mem::size_of_val(&corner_pref) as u32,
    );
    // Disable DWM window open/close/minimize/maximize animations per user requirement
    let disable_trans: BOOL = true.into();
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_TRANSITIONS_FORCEDISABLED,
        &disable_trans as *const _ as *const c_void,
        std::mem::size_of_val(&disable_trans) as u32,
    );
    let dark_mode: BOOL = is_dark.into();
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        &dark_mode as *const _ as *const c_void,
        std::mem::size_of_val(&dark_mode) as u32,
    );
}

unsafe fn ensure_window_on_screen(hwnd: HWND) {
    let mut rc = RECT::default();
    if GetWindowRect(hwnd, &mut rc).is_err() {
        return;
    }
    let hmon = MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST);
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
        return;
    }
    let work = mi.rcWork;
    let w = rc.right - rc.left;
    let h = rc.bottom - rc.top;
    let out_of_bounds = rc.right < work.left + 80
        || rc.left > work.right - 80
        || rc.top < work.top - 10
        || rc.top > work.bottom - 60;
    if out_of_bounds {
        let nx = work.left + ((work.right - work.left) - w) / 2;
        let ny = work.top + ((work.bottom - work.top) - h) / 2;
        let _ = SetWindowPos(hwnd, None, nx, ny, 0, 0, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

fn ensure_anim_timer(st: &mut AppState) {
    let Some(hwnd) = st.main_hwnd else {
        return;
    };
    if !st.anim_running {
        st.anim_running = true;
        st.last_anim_tick = Instant::now();
        unsafe {
            let _ = SetTimer(hwnd, TIMER_ANIM, 16, None);
        }
    }
}

// ---------------- Hidden Host Window Procedure ----------------

unsafe extern "system" fn host_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(handled) = with_app(|rc| handle_host_message(rc, hwnd, msg, wparam, lparam)) {
        if let Some(res) = handled {
            return res;
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn handle_host_message(
    rc: &Rc<RefCell<AppState>>,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    let (wake_id, tb_created_id) = {
        let st = rc.borrow();
        (st.wake_msg_id, st.taskbar_created_msg_id)
    };

    if wake_id != 0 && msg == wake_id {
        app_log("收到单实例唤醒请求，拉起主窗口");
        open_or_focus_main_window(rc);
        return Some(LRESULT(0));
    }
    if tb_created_id != 0 && msg == tb_created_id {
        let mut st = rc.borrow_mut();
        let info = st.battery.clone();
        let show_pct = st.settings.show_percent_in_tray;
        if let Some(tray) = &mut st.tray {
            tray.re_add();
            tray.update(&info, show_pct);
        }
        app_log("检测到 Explorer 任务栏重建，已自动恢复托盘图标");
        return Some(LRESULT(0));
    }

    match msg {
        WM_APP_BATTERY_UPDATED => {
            let mut auto_sync_mode: Option<ConnectionMode> = None;
            {
                let mut st = rc.borrow_mut();
                let snap = st.monitor.snapshot();
                let low_alert = st.settings.low_battery_alert;
                let threshold = st.settings.alert_threshold;
                let should_toast = st.alert_state.evaluate(low_alert, &snap, threshold);
                let show_pct = st.settings.show_percent_in_tray;
                if let Some(tray) = &mut st.tray {
                    tray.update(&snap, show_pct);
                    if should_toast {
                        tray.notify_low_battery(snap.percent);
                        app_log(&format!(
                            "低电量提醒：{}%（阈值 {}%）",
                            snap.percent, st.settings.alert_threshold
                        ));
                    }
                }

                // Auto-read mouse config once on wake from sleep or Usb <-> Radio24G switch
                if snap.success && !snap.stale && !st.mouse_ui.busy {
                    let mode_changed = match st.mouse_ui.synced_mode {
                        Some(prev)
                            if prev != ConnectionMode::Unknown
                                && snap.mode != ConnectionMode::Unknown
                                && prev != snap.mode =>
                        {
                            true
                        }
                        _ => false,
                    };
                    if !st.mouse_ui.loaded || mode_changed {
                        st.mouse_ui.busy = true;
                        auto_sync_mode = Some(snap.mode);
                    } else if st.mouse_ui.synced_mode == Some(ConnectionMode::Unknown)
                        && snap.mode != ConnectionMode::Unknown
                    {
                        st.mouse_ui.synced_mode = Some(snap.mode);
                    }
                }

                st.battery = snap;
                if let Some(mw) = st.main_hwnd {
                    ensure_anim_timer(&mut st);
                    unsafe {
                        let _ = InvalidateRect(mw, None, false);
                    }
                }
            }
            if let Some(mode) = auto_sync_mode {
                spawn_mouse_read(&rc.borrow(), mode);
            }
            Some(LRESULT(0))
        }
        WM_APP_ASYNC_DONE => {
            let mut st = rc.borrow_mut();
            while let Ok(ev) = st.async_rx.try_recv() {
                match ev {
                    AsyncMsg::UpdateChecked(info) => {
                        app_log(&format!(
                            "更新检查: latest={} available={} err={}",
                            info.latest_version, info.available, info.error
                        ));
                        st.settings.last_update_check = local_date_now();
                        st.settings.save();
                        st.update_info = info;
                    }
                    AsyncMsg::MouseRead { mode, cfg } => {
                        st.mouse_ui.busy = false;
                        let eff_mode = if mode != ConnectionMode::Unknown {
                            mode
                        } else {
                            st.battery.mode
                        };
                        if cfg.success {
                            for i in 0..6 {
                                st.mouse_ui.stages_text[i] = cfg.dpi_stages[i].to_string();
                            }
                            if (0..=5).contains(&cfg.usb_dpi_index) {
                                st.mouse_ui.known_usb_dpi_idx = Some(cfg.usb_dpi_index as usize);
                            }
                            if (0..=5).contains(&cfg.wireless_dpi_index) {
                                st.mouse_ui.known_wireless_dpi_idx =
                                    Some(cfg.wireless_dpi_index as usize);
                            }
                            let dpi_idx = cfg.active_dpi_index_for(eff_mode);
                            if (0..=5).contains(&dpi_idx) {
                                st.mouse_ui.active_dpi_index = dpi_idx as usize;
                            }
                            let rate_idx = cfg.active_rate_index(eff_mode);
                            if (0..RATE_HZ.len() as i32).contains(&rate_idx) {
                                st.mouse_ui.rate_index = rate_idx as usize;
                                st.settings.rate_hz = RATE_HZ[rate_idx as usize];
                            }
                            st.settings.dpi_stages = cfg.dpi_stages;
                            st.settings.active_dpi_index = st.mouse_ui.active_dpi_index;
                            st.settings.save();

                            st.mouse_ui.loaded = true;
                            st.mouse_ui.synced_mode = Some(eff_mode);
                            st.mouse_ui.status_is_error = false;
                            st.mouse_ui.status = format!(
                                "已同步板载配置 · 档位 {} · {} Hz",
                                st.mouse_ui.active_dpi_index + 1,
                                st.settings.rate_hz
                            );
                        } else {
                            st.mouse_ui.status_is_error = true;
                            st.mouse_ui.status = if cfg.raw.starts_with("00 00") {
                                "鼠标休眠中，轻动鼠标后点击同步".to_string()
                            } else {
                                format!("读取失败：{}", cfg.error)
                            };
                        }
                    }
                    AsyncMsg::DpiWritten {
                        stages,
                        active_idx,
                        res,
                    } => {
                        st.mouse_ui.busy = false;
                        match res {
                            Ok(()) => {
                                st.settings.dpi_stages = stages;
                                st.settings.active_dpi_index = active_idx;
                                st.settings.save();
                                match st.battery.mode {
                                    ConnectionMode::Usb => {
                                        st.mouse_ui.known_usb_dpi_idx = Some(active_idx);
                                    }
                                    ConnectionMode::Radio24G => {
                                        st.mouse_ui.known_wireless_dpi_idx = Some(active_idx);
                                    }
                                    _ => {
                                        st.mouse_ui.known_usb_dpi_idx = Some(active_idx);
                                        st.mouse_ui.known_wireless_dpi_idx = Some(active_idx);
                                    }
                                }
                                st.mouse_ui.status_is_error = false;
                                st.mouse_ui.status = format!(
                                    "DPI 已写入 · 档位 {} = {} DPI",
                                    active_idx + 1,
                                    stages[active_idx]
                                );
                            }
                            Err(e) => {
                                st.mouse_ui.status_is_error = true;
                                st.mouse_ui.status = format!("DPI 写入失败：{e}");
                            }
                        }
                    }
                    AsyncMsg::RateWritten { rate_idx, res } => {
                        st.mouse_ui.busy = false;
                        match res {
                            Ok(()) => {
                                let hz = RATE_HZ[rate_idx.min(5)];
                                st.settings.rate_hz = hz;
                                st.settings.save();
                                st.mouse_ui.status_is_error = false;
                                st.mouse_ui.status = format!("回报率已写入 · {hz} Hz");
                            }
                            Err(e) => {
                                st.mouse_ui.status_is_error = true;
                                st.mouse_ui.status = format!("回报率写入失败：{e}");
                            }
                        }
                    }
                }
            }
            if let Some(mw) = st.main_hwnd {
                unsafe {
                    let _ = InvalidateRect(mw, None, false);
                }
            }
            Some(LRESULT(0))
        }
        WM_TRAY_ICON => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                let allow = {
                    let mut st = rc.borrow_mut();
                    let now = Instant::now();
                    let ok = st
                        .last_tray_open_at
                        .map(|t| now.saturating_duration_since(t).as_millis() >= 180)
                        .unwrap_or(true);
                    if ok {
                        st.last_tray_open_at = Some(now);
                    }
                    ok
                };
                if allow {
                    open_or_focus_main_window(rc);
                }
            } else if ev == WM_RBUTTONUP {
                let (info, is_dark) = {
                    let st = rc.borrow();
                    (st.battery.clone(), st.settings.effective_dark())
                };
                show_popup_menu(hwnd, &info, is_dark);
            }
            Some(LRESULT(0))
        }
        WM_TRAY_COMMAND => {
            match wparam.0 {
                TRAY_CMD_OPEN => open_or_focus_main_window(rc),
                TRAY_CMD_REFRESH => rc.borrow().monitor.request_refresh(),
                TRAY_CMD_EXIT => unsafe { PostQuitMessage(0) },
                _ => {}
            }
            Some(LRESULT(0))
        }
        WM_POWERBROADCAST => {
            if wparam.0 == PBT_APMRESUMEAUTOMATIC || wparam.0 == PBT_APMRESUMESUSPEND {
                app_log("检测到系统休眠唤醒，安排即时电量与配置刷新");
                unsafe {
                    let _ = SetTimer(hwnd, TIMER_WAKE_REFRESH, 1400, None);
                }
            }
            Some(LRESULT(1))
        }
        WM_DEVICECHANGE => {
            unsafe {
                let _ = SetTimer(hwnd, TIMER_WAKE_REFRESH, 1200, None);
            }
            Some(LRESULT(1))
        }
        WM_SETTINGCHANGE | WM_DISPLAYCHANGE => {
            let mut st = rc.borrow_mut();
            let info = st.battery.clone();
            let show_pct = st.settings.show_percent_in_tray;
            let is_dark = st.settings.effective_dark();
            if let Some(tray) = &mut st.tray {
                tray.refresh_theme_or_dpi(&info, show_pct);
            }
            if let Some(mw) = st.main_hwnd {
                unsafe {
                    apply_win11_window_attributes(mw, is_dark);
                    let _ = InvalidateRect(mw, None, false);
                }
            }
            Some(LRESULT(0))
        }
        WM_TIMER => {
            if wparam.0 == TIMER_TRIM_MEM {
                unsafe {
                    let _ = KillTimer(hwnd, TIMER_TRIM_MEM);
                }
                if rc.borrow().main_hwnd.is_none() {
                    trim_working_set();
                }
            } else if wparam.0 == TIMER_WAKE_REFRESH {
                unsafe {
                    let _ = KillTimer(hwnd, TIMER_WAKE_REFRESH);
                }
                rc.borrow().monitor.request_refresh();
            }
            Some(LRESULT(0))
        }
        _ => None,
    }
}

// ---------------- Main Native UI Window Procedure ----------------

unsafe extern "system" fn main_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(handled) = with_app(|rc| handle_main_message(rc, hwnd, msg, wparam, lparam)) {
        if let Some(res) = handled {
            return res;
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn client_logical_size(hwnd: HWND) -> (f32, f32, f32) {
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96) as f32;
        let scale = dpi / 96.0;
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        (
            ((rc.right - rc.left).max(1) as f32) / scale,
            ((rc.bottom - rc.top).max(1) as f32) / scale,
            dpi,
        )
    }
}

fn mouse_logical_pos(hwnd: HWND, lparam: LPARAM) -> (f32, f32) {
    let dpi = unsafe { GetDpiForWindow(hwnd).max(96) as f32 };
    let scale = dpi / 96.0;
    let px = (lparam.0 & 0xFFFF) as i16 as f32;
    let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
    (px / scale, py / scale)
}

fn handle_main_message(
    rc: &Rc<RefCell<AppState>>,
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> Option<LRESULT> {
    match msg {
        WM_ERASEBKGND => Some(LRESULT(1)),
        WM_NCLBUTTONDBLCLK => {
            // Suppress Aero double-click maximize (window has only Close button, no maximize)
            Some(LRESULT(0))
        }
        WM_NCHITTEST => {
            let dpi = unsafe { GetDpiForWindow(hwnd).max(96) as f32 };
            let scale = dpi / 96.0;
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut wr = RECT::default();
            unsafe {
                let _ = GetWindowRect(hwnd, &mut wr);
            }
            let lx = ((sx - wr.left) as f32) / scale;
            let ly = ((sy - wr.top) as f32) / scale;

            let st = rc.borrow();
            if st.sheet_open {
                return Some(LRESULT(HTCLIENT as isize));
            }
            let over_control = st.hit_zones.iter().any(|z| z.rect.contains(lx, ly));
            if !over_control && ly >= 0.0 && ly <= 64.0 {
                return Some(LRESULT(HTCAPTION as isize));
            }
            Some(LRESULT(HTCLIENT as isize))
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
                let hovered = rc.borrow().hovered_action.is_some();
                unsafe {
                    let cur = LoadCursorW(None, if hovered { IDC_HAND } else { IDC_ARROW })
                        .unwrap_or_default();
                    windows::Win32::UI::WindowsAndMessaging::SetCursor(cur);
                }
                return Some(LRESULT(1));
            }
            None
        }
        WM_DPICHANGED => {
            let suggested = unsafe { &*(lparam.0 as *const RECT) };
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let _ = InvalidateRect(hwnd, None, false);
            }
            Some(LRESULT(0))
        }
        WM_SIZE => {
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            Some(LRESULT(0))
        }
        WM_MOUSEMOVE => {
            let (lx, ly) = mouse_logical_pos(hwnd, lparam);
            let mut st = rc.borrow_mut();
            let hit = st
                .hit_zones
                .iter()
                .rev()
                .find(|z| z.rect.contains(lx, ly))
                .map(|z| z.action);
            if hit != st.hovered_action {
                st.hovered_action = hit;
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            Some(LRESULT(0))
        }
        WM_LBUTTONDOWN => {
            let (lx, ly) = mouse_logical_pos(hwnd, lparam);
            let mut st = rc.borrow_mut();
            let hit = st
                .hit_zones
                .iter()
                .rev()
                .find(|z| z.rect.contains(lx, ly))
                .map(|z| z.action);
            if hit != Some(UiAction::FocusCustomDpiInput) && st.mouse_ui.editing_custom {
                st.editing_custom_blur();
            }
            st.pressed_action = hit;
            if hit.is_some() {
                unsafe {
                    SetCapture(hwnd);
                }
            }
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            Some(LRESULT(0))
        }
        WM_LBUTTONUP => {
            unsafe {
                let _ = ReleaseCapture();
            }
            let (lx, ly) = mouse_logical_pos(hwnd, lparam);
            let triggered = {
                let mut st = rc.borrow_mut();
                let pressed = st.pressed_action.take();
                let hit = st
                    .hit_zones
                    .iter()
                    .rev()
                    .find(|z| z.rect.contains(lx, ly))
                    .map(|z| z.action);
                if pressed.is_some() && pressed == hit {
                    hit
                } else {
                    None
                }
            };
            if let Some(act) = triggered {
                dispatch_ui_action(rc, act);
            } else {
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            Some(LRESULT(0))
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as f32 / 120.0;
            let step = delta * 46.0;
            let mut st = rc.borrow_mut();
            if st.sheet_open {
                st.sheet_scroll_y = (st.sheet_scroll_y - step).clamp(0.0, st.sheet_max_scroll_y);
            } else {
                let tab = st.active_tab;
                let max_s = st.max_scroll_y[tab];
                st.scroll_y[tab] = (st.scroll_y[tab] - step).clamp(0.0, max_s);
            }
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            Some(LRESULT(0))
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            let mut close_window = false;
            {
                let mut st = rc.borrow_mut();
                if st.mouse_ui.editing_custom {
                    let idx = st.mouse_ui.active_dpi_index;
                    if vk == VK_BACK.0 {
                        st.mouse_ui.stages_text[idx].pop();
                        unsafe {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        return Some(LRESULT(0));
                    } else if vk == VK_RETURN.0 || vk == VK_ESCAPE.0 {
                        st.editing_custom_blur();
                        unsafe {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                        return Some(LRESULT(0));
                    }
                } else if vk == VK_ESCAPE.0 {
                    if st.sheet_open {
                        st.sheet_open = false;
                        ensure_anim_timer(&mut st);
                    } else {
                        close_window = true;
                    }
                }
            }
            if close_window {
                close_main_window_to_tray(rc);
            }
            Some(LRESULT(0))
        }
        WM_CHAR => {
            let ch = (wparam.0 as u32).try_into().unwrap_or('\0');
            if ch.is_ascii_digit() {
                let mut st = rc.borrow_mut();
                if st.mouse_ui.editing_custom {
                    let idx = st.mouse_ui.active_dpi_index;
                    if st.mouse_ui.stages_text[idx].len() < 5 {
                        st.mouse_ui.stages_text[idx].push(ch);
                        unsafe {
                            let _ = InvalidateRect(hwnd, None, false);
                        }
                    }
                }
            }
            Some(LRESULT(0))
        }
        WM_TIMER => {
            if wparam.0 == TIMER_ANIM {
                let mut st = rc.borrow_mut();
                let now = Instant::now();
                let dt = now
                    .saturating_duration_since(st.last_anim_tick)
                    .as_secs_f32()
                    .clamp(0.001, 0.08);
                st.last_anim_tick = now;

                let mut active = false;

                // 1) Tab selection pill spring slide (`DESIGN.md` §6: 250ms)
                let target_tab = st.active_tab as f32;
                let tab_diff = target_tab - st.tab_pill_pos;
                if tab_diff.abs() > 0.003 {
                    st.tab_pill_pos += tab_diff * (dt * 18.0).min(1.0);
                    active = true;
                } else {
                    st.tab_pill_pos = target_tab;
                }

                // 2) Hero figure smooth count-up (`DESIGN.md` §6: 400ms)
                if st.battery.success && st.battery.percent >= 0 {
                    let target_fig = st.battery.percent as f32;
                    let fig_diff = target_fig - st.display_figure;
                    if fig_diff.abs() > 0.08 {
                        st.display_figure += fig_diff * (dt * 11.0).min(1.0);
                        active = true;
                    } else {
                        st.display_figure = target_fig;
                    }
                }

                // 3) Changelog Glass Sheet slide/fade
                let target_sheet = if st.sheet_open { 1.0 } else { 0.0 };
                let sh_diff = target_sheet - st.sheet_progress;
                if sh_diff.abs() > 0.005 {
                    st.sheet_progress += sh_diff * (dt * 16.0).min(1.0);
                    active = true;
                } else {
                    st.sheet_progress = target_sheet;
                }

                if !active {
                    st.anim_running = false;
                    unsafe {
                        let _ = KillTimer(hwnd, TIMER_ANIM);
                    }
                }
                unsafe {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            Some(LRESULT(0))
        }
        WM_CLOSE => {
            close_main_window_to_tray(rc);
            Some(LRESULT(0))
        }
        WM_DESTROY => Some(LRESULT(0)),
        WM_PAINT => {
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                let _ = BeginPaint(hwnd, &mut ps);
                paint_main_window(&mut rc.borrow_mut(), hwnd);
                let _ = EndPaint(hwnd, &ps);
            }
            Some(LRESULT(0))
        }
        _ => None,
    }
}

fn dispatch_ui_action(rc: &Rc<RefCell<AppState>>, act: UiAction) {
    match act {
        UiAction::CloseToTray => {
            close_main_window_to_tray(rc);
            return;
        }
        UiAction::ExitApplication => {
            unsafe {
                PostQuitMessage(0);
            }
            return;
        }
        _ => {}
    }

    let mut spawn_cfg_read: Option<ConnectionMode> = None;
    let mut spawn_dpi_write: Option<(
        [i32; 6],
        usize,
        ConnectionMode,
        Option<usize>,
        Option<usize>,
        mpsc::Sender<AsyncMsg>,
        isize,
    )> = None;
    let mut spawn_rate_write: Option<(usize, mpsc::Sender<AsyncMsg>, isize)> = None;
    let mut browse_url: Option<String> = None;

    {
        let mut st = rc.borrow_mut();
        match act {
            UiAction::SelectTab(idx) => {
                let next = idx.min(2);
                if st.active_tab != next {
                    st.active_tab = next;
                    if next == 1 && !st.mouse_ui.loaded && !st.mouse_ui.busy {
                        st.mouse_ui.busy = true;
                        st.mouse_ui.status_is_error = false;
                        st.mouse_ui.status = "正在从鼠标读取板载配置…".into();
                        spawn_cfg_read = Some(st.battery.mode);
                    }
                    ensure_anim_timer(&mut st);
                }
            }
            UiAction::RefreshBattery => {
                st.monitor.request_refresh();
            }
            UiAction::SetRefreshInterval(sec) => {
                st.settings.refresh_seconds = sec;
                st.settings.save();
                st.monitor.set_interval(sec);
            }
            UiAction::JumpToAlertSettings => {
                st.active_tab = 2;
                ensure_anim_timer(&mut st);
            }
            UiAction::SyncMouseConfig => {
                if !st.mouse_ui.busy {
                    st.mouse_ui.busy = true;
                    st.mouse_ui.status_is_error = false;
                    st.mouse_ui.status = "正在从鼠标读取板载配置…".into();
                    spawn_cfg_read = Some(st.battery.mode);
                }
            }
            UiAction::SelectDpiStage(idx) => {
                st.mouse_ui.active_dpi_index = idx.min(5);
                st.mouse_ui.editing_custom = false;
            }
            UiAction::SelectDpiPreset(val) => {
                let idx = st.mouse_ui.active_dpi_index;
                st.mouse_ui.editing_custom = false;
                st.mouse_ui.set_stage_val(idx, val);
            }
            UiAction::StepCustomDpi(delta) => {
                let idx = st.mouse_ui.active_dpi_index;
                let cur = st.mouse_ui.stage_val(idx);
                st.mouse_ui.editing_custom = false;
                st.mouse_ui.set_stage_val(idx, cur + delta);
            }
            UiAction::FocusCustomDpiInput => {
                st.mouse_ui.editing_custom = true;
            }
            UiAction::WriteDpi => {
                if !st.mouse_ui.busy {
                    st.editing_custom_blur();
                    let mut stages = [0i32; 6];
                    let mut bad: Option<usize> = None;
                    for (i, slot) in stages.iter_mut().enumerate() {
                        match st.mouse_ui.stages_text[i].trim().parse::<i32>() {
                            Ok(v) if (100..=42000).contains(&v) && v % 10 == 0 => *slot = v,
                            _ => {
                                bad = Some(i);
                                break;
                            }
                        }
                    }
                    if let Some(i) = bad {
                        st.mouse_ui.status_is_error = true;
                        st.mouse_ui.status = format!(
                            "档位 {} 的 DPI 需在 100–42000 之间且为 10 的倍数",
                            i + 1
                        );
                    } else {
                        st.mouse_ui.busy = true;
                        st.mouse_ui.status_is_error = false;
                        st.mouse_ui.status = "正在写入 DPI 配置…".into();
                        spawn_dpi_write = Some((
                            stages,
                            st.mouse_ui.active_dpi_index,
                            st.battery.mode,
                            st.mouse_ui.known_usb_dpi_idx,
                            st.mouse_ui.known_wireless_dpi_idx,
                            st.async_tx.clone(),
                            st.host_hwnd.0 as isize,
                        ));
                    }
                }
            }
            UiAction::SelectPollingRate(idx) => {
                st.mouse_ui.rate_index = idx.min(RATE_HZ.len() - 1);
            }
            UiAction::WritePollingRate => {
                if !st.mouse_ui.busy {
                    st.mouse_ui.busy = true;
                    st.mouse_ui.status_is_error = false;
                    st.mouse_ui.status = "正在写入回报率…".into();
                    spawn_rate_write = Some((
                        st.mouse_ui.rate_index,
                        st.async_tx.clone(),
                        st.host_hwnd.0 as isize,
                    ));
                }
            }
            UiAction::SetThemeMode(idx) => {
                st.settings.theme_mode = match idx {
                    1 => "light".into(),
                    2 => "dark".into(),
                    _ => "system".into(),
                };
                st.settings.save();
                let is_dark = st.settings.effective_dark();
                if let Some(mw) = st.main_hwnd {
                    unsafe {
                        apply_win11_window_attributes(mw, is_dark);
                    }
                }
            }
            UiAction::ToggleAutoStart => {
                st.settings.auto_start = !st.settings.auto_start;
                st.settings.save();
                autostart::set_enabled(st.settings.auto_start);
            }
            UiAction::ToggleTrayPercent => {
                st.settings.show_percent_in_tray = !st.settings.show_percent_in_tray;
                st.settings.save();
                let info = st.battery.clone();
                let show_pct = st.settings.show_percent_in_tray;
                if let Some(tray) = &mut st.tray {
                    tray.update(&info, show_pct);
                }
            }
            UiAction::ToggleLowBatteryAlert => {
                st.settings.low_battery_alert = !st.settings.low_battery_alert;
                st.settings.save();
            }
            UiAction::SetAlertThreshold(t) => {
                st.settings.alert_threshold = t;
                st.settings.save();
            }
            UiAction::ToggleCheckUpdates => {
                st.settings.check_updates = !st.settings.check_updates;
                st.settings.save();
            }
            UiAction::OpenAboutSheet => {
                st.sheet_open = true;
                st.sheet_scroll_y = 0.0;
                ensure_anim_timer(&mut st);
            }
            UiAction::CloseAboutSheet => {
                st.sheet_open = false;
                ensure_anim_timer(&mut st);
            }
            UiAction::OpenReleaseUrl => {
                if !st.update_info.html_url.is_empty() {
                    browse_url = Some(st.update_info.html_url.clone());
                }
            }
            UiAction::CloseToTray | UiAction::ExitApplication => {}
        }

        if let Some(mw) = st.main_hwnd {
            unsafe {
                let _ = InvalidateRect(mw, None, false);
            }
        }
    }

    if let Some(mode) = spawn_cfg_read {
        spawn_mouse_read(&rc.borrow(), mode);
    }
    if let Some((stages, active_idx, mode, usb_idx, g_idx, tx, hwnd_raw)) = spawn_dpi_write {
        let _ = thread::Builder::new()
            .name("mchose-dpi-write".into())
            .spawn(move || {
                let res = set_dpi(&stages, active_idx, mode, usb_idx, g_idx);
                let _ = tx.send(AsyncMsg::DpiWritten {
                    stages,
                    active_idx,
                    res,
                });
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_raw as *mut _),
                        WM_APP_ASYNC_DONE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            });
    }
    if let Some((rate_idx, tx, hwnd_raw)) = spawn_rate_write {
        let _ = thread::Builder::new()
            .name("mchose-rate-write".into())
            .spawn(move || {
                let res = set_rate(rate_idx);
                let _ = tx.send(AsyncMsg::RateWritten { rate_idx, res });
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_raw as *mut _),
                        WM_APP_ASYNC_DONE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            });
    }
    if let Some(url) = browse_url {
        unsafe {
            let url_h = HSTRING::from(url);
            let _ = ShellExecuteW(None, w!("open"), &url_h, None, None, SW_SHOW);
        }
    }
}

// ---------------- Native Design Painting (`DESIGN.md` & `native.jpg`) ----------------

fn paint_main_window(st: &mut AppState, hwnd: HWND) {
    let (vw, vh, dpi) = client_logical_size(hwnd);
    let Some(mut d2d) = st.d2d.take() else {
        return;
    };

    let rt_res = d2d.ensure_target(hwnd, dpi).cloned();
    let Ok(rt_hwnd) = rt_res else {
        st.d2d = Some(d2d);
        return;
    };
    let rt: ID2D1RenderTarget = rt_hwnd.into();

    let pal = NativePalette::for_dark(st.settings.effective_dark());
    st.hit_zones.clear();

    let breathe = {
        let elapsed = st.started_at.elapsed().as_secs_f32();
        1.0 + 0.04 * (elapsed * std::f32::consts::TAU / motion::NOW_BREATHE_PERIOD_SEC).sin()
    };

    unsafe {
        rt.BeginDraw();

        // 1) Atmosphere Backdrop (`DESIGN.md` §4: Scenic on Tab 0 Hero, Quiet on Tabs 1 & 2)
        let is_hero = st.active_tab == 0;
        d2d.draw_atmosphere(&rt, &pal, vw, vh, is_hero);

        // Centered content container (capped at 980pt on ultrawide monitors)
        let margin = if is_hero {
            spacing::PAGE_HERO
        } else {
            spacing::PAGE_LIST
        };
        let content_w = (vw - margin * 2.0).min(spacing::MAX_CONTENT_WIDTH).max(300.0);
        let content_x = ((vw - content_w) * 0.5).max(margin);
        let wide = content_w >= (spacing::WIDE_LAYOUT_THRESHOLD - margin * 2.0);

        // 2) Active Tab Content (scrollable under the floating bottom tab bar)
        match st.active_tab {
            0 => draw_battery_hero_screen(st, &d2d, &rt, &pal, content_x, content_w, vh, wide, breathe),
            1 => draw_mouse_studio_screen(st, &d2d, &rt, &pal, content_x, content_w, vh, wide),
            _ => draw_settings_screen(st, &d2d, &rt, &pal, content_x, content_w, vh, wide),
        }

        // 3) Floating Top Toolbar Chrome (`DESIGN.md` §4 Navigation: transparent over atmosphere!)
        draw_floating_top_bar(st, &d2d, &rt, &pal, content_x, vw, margin);

        // 4) Floating Bottom Glass Tab Bar + Detached Refresh Circle (`native.jpg` signature!)
        draw_floating_tab_bar(st, &d2d, &rt, &pal, vw, vh);

        // 5) Optional Native Glass Bottom Sheet (Version Changelog)
        if st.sheet_progress > 0.01 {
            draw_changelog_sheet(st, &d2d, &rt, &pal, vw, vh);
        }

        let draw_hr = rt.EndDraw(None, None);
        if draw_hr.is_err() {
            d2d.discard_target();
        }
    }

    st.d2d = Some(d2d);
}

fn action_scale_opacity(st: &AppState, act: UiAction) -> (f32, f32) {
    if st.pressed_action == Some(act) {
        (motion::PRESS_SCALE, motion::PRESS_OPACITY)
    } else if st.hovered_action == Some(act) {
        (1.0, 0.96)
    } else {
        (1.0, 1.0)
    }
}

fn register_hit(st: &mut AppState, rect: RectF, action: UiAction) {
    if !st.sheet_open
        || matches!(
            action,
            UiAction::CloseAboutSheet | UiAction::CloseToTray
        )
    {
        st.hit_zones.push(HitZone { rect, action });
    }
}

fn draw_floating_top_bar(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    content_x: f32,
    vw: f32,
    margin: f32,
) {
    let top_y = spacing::TOOLBAR_TOP;

    // Left: 44pt floating glass context capsule (13pt amber glyph + 15pt/600 ink label)
    let pill_label = match st.active_tab {
        0 => {
            let dev = if st.battery.device_name.is_empty() {
                "MCHOSE A7 V2 Ultra+"
            } else {
                st.battery.device_name.as_str()
            };
            if st.battery.success && !st.battery.stale {
                format!("{} · {}", dev, st.battery.mode.short_label())
            } else {
                format!("{} · 休眠", dev)
            }
        }
        1 => format!(
            "{} · 档位 {}",
            st.battery.mode.short_label(),
            st.mouse_ui.active_dpi_index + 1
        ),
        _ => format!("{} · v{}", APP_NAME, APP_VERSION),
    };

    let close_x = vw - margin - spacing::TOOLBAR_H;
    let max_pill_w = (close_x - content_x - 12.0).max(120.0);
    let (text_w, _) = d2d.measure_text(&pill_label, typography::TOOLBAR_PILL, 420.0, false);
    let pill_w = (spacing::TOOLBAR_PILL_PAD_X * 2.0 + 18.0 + text_w).min(max_pill_w);
    let pill_rect = RectF::new(content_x, top_y, pill_w, spacing::TOOLBAR_H);
    d2d.draw_glass_surface(rt, pal, pill_rect, radius::FULL, false, 1.0);

    if let Some(amber_b) = d2d.solid(rt, pal.tint) {
        draw_icon(
            rt,
            &d2d.d2d_factory,
            Some(&d2d.round_stroke),
            IconKind::MouseGlyph,
            pill_rect.x + spacing::TOOLBAR_PILL_PAD_X + 6.5,
            pill_rect.cy(),
            14.5,
            &amber_b,
            1.8,
        );
    }
    let avail_text_w = (pill_w - spacing::TOOLBAR_PILL_PAD_X * 2.0 - 18.0).max(20.0);
    d2d.draw_text(
        rt,
        &pill_label,
        typography::TOOLBAR_PILL,
        pal.ink,
        RectF::new(
            pill_rect.x + spacing::TOOLBAR_PILL_PAD_X + 18.0,
            pill_rect.y,
            avail_text_w,
            pill_rect.h,
        ),
        TextAlign::Left,
        true,
        false,
    );

    // Right: ONLY the 44pt floating glass Close circle (no minimize/maximize buttons!)
    let close_rect = RectF::new(
        close_x,
        top_y,
        spacing::TOOLBAR_H,
        spacing::TOOLBAR_H,
    );
    let (sc, op) = action_scale_opacity(st, UiAction::CloseToTray);
    d2d.with_scale(rt, close_rect.cx(), close_rect.cy(), sc, || {
        d2d.draw_glass_surface(rt, pal, close_rect, radius::FULL, false, op);
        let close_hovered = st.hovered_action == Some(UiAction::CloseToTray);
        let glyph_col = if close_hovered { pal.error } else { pal.ink };
        if let Some(b) = d2d.solid(rt, glyph_col) {
            draw_icon(
                rt,
                &d2d.d2d_factory,
                Some(&d2d.round_stroke),
                IconKind::Close,
                close_rect.cx(),
                close_rect.cy(),
                17.0,
                &b,
                1.9,
            );
        }
    });
    register_hit(st, close_rect, UiAction::CloseToTray);
}

#[allow(clippy::too_many_arguments)]
fn draw_battery_hero_screen(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    cx: f32,
    cw: f32,
    vh: f32,
    wide: bool,
    breathe: f32,
) {
    let scroll = st.scroll_y[0];
    let top_start = spacing::TOOLBAR_TOP + spacing::TOOLBAR_H + 18.0 - scroll;

    let ok = st.battery.success && st.battery.percent >= 0;
    let sleeping = st.battery.stale || !st.battery.success;

    let eyebrow = if sleeping && ok {
        format!("{} · 上次同步电量", st.battery.mode.label())
    } else if sleeping {
        "等待设备唤醒 · 2.4G / USB 有线".to_string()
    } else {
        format!("{} · 剩余电量", st.battery.mode.label())
    };

    let digits = if ok {
        format!("{}", (st.display_figure.round() as i32).clamp(0, 100))
    } else {
        "—".to_string()
    };

    let statement = if sleeping {
        "鼠标休眠中 Zzz"
    } else if st.battery.is_full() {
        "电池已充满"
    } else if st.battery.charging() {
        "正在充电中"
    } else if st.battery.percent <= st.settings.alert_threshold {
        "电量偏低，建议及时充电"
    } else {
        "正常放电中"
    };

    let note = if st.battery.smoothed() && st.battery.charging() {
        format!(
            "充电电压平滑中 · 固件原始值 {}%（每 60 秒平滑 +1%）",
            st.battery.raw_percent
        )
    } else if sleeping && ok {
        format!(
            "保留 {} 的读数 · 轻动鼠标或点刷新唤醒",
            st.battery.updated_hms
        )
    } else if !ok && !st.battery.error.is_empty() {
        st.battery.error.clone()
    } else {
        format!(
            "当前档位 {} DPI · {} Hz 回报率",
            st.settings.dpi_stages[st.settings.active_dpi_index.min(5)],
            st.settings.rate_hz
        )
    };

    if wide {
        let gap = 22.0;
        let left_w = (cw * 0.51).floor();
        let right_w = cw - left_w - gap;
        let right_x = cx + left_w + gap;

        // Left Column: Hero Block directly on Scenic atmosphere + Clear-Glass Progress & Stamps Panel
        let compact_v = vh < 590.0;
        let hero_end_y = draw_hero_block_on_air(
            d2d,
            rt,
            pal,
            cx,
            top_start + 4.0,
            left_w,
            &eyebrow,
            &digits,
            statement,
            &note,
            compact_v,
        );

        let chart_y = (hero_end_y + if compact_v { 20.0 } else { 30.0 })
            .min(vh - spacing::BOTTOM_CONTENT_CLEARANCE - 166.0)
            .max(hero_end_y + 14.0);
        let chart_rect = RectF::new(cx, chart_y, left_w, 162.0);
        draw_battery_progress_panel(st, d2d, rt, pal, chart_rect, true, breathe);

        // Right Column: Refresh Panel + Device & Alert List Panel
        let mut ry = top_start + 6.0;
        ry = draw_refresh_panel(st, d2d, rt, pal, right_x, ry, right_w);
        ry += spacing::PANEL_GAP;
        ry = draw_device_details_panel(st, d2d, rt, pal, right_x, ry, right_w);

        let total_h = (ry + scroll) + spacing::BOTTOM_CONTENT_CLEARANCE;
        st.max_scroll_y[0] = (total_h - vh).max(0.0);
    } else {
        // Single-column Native phone/compact hero flow (`native.jpg` Screen 1)
        let hero_end_y = draw_hero_block_on_air(
            d2d,
            rt,
            pal,
            cx,
            top_start + 6.0,
            cw,
            &eyebrow,
            &digits,
            statement,
            &note,
            false,
        );

        let mut cy = hero_end_y + 28.0;
        let chart_rect = RectF::new(cx, cy, cw, 162.0);
        draw_battery_progress_panel(st, d2d, rt, pal, chart_rect, true, breathe);
        cy += 162.0 + spacing::PANEL_GAP;

        cy = draw_refresh_panel(st, d2d, rt, pal, cx, cy, cw);
        cy += spacing::PANEL_GAP;
        cy = draw_device_details_panel(st, d2d, rt, pal, cx, cy, cw);

        let total_h = (cy + scroll) + spacing::BOTTOM_CONTENT_CLEARANCE;
        st.max_scroll_y[0] = (total_h - vh).max(0.0);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_hero_block_on_air(
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    x: f32,
    y: f32,
    w: f32,
    eyebrow: &str,
    digits: &str,
    statement: &str,
    note: &str,
    compact: bool,
) -> f32 {
    // 1) Eyebrow: 17pt/600 Ink 2
    d2d.draw_text(
        rt,
        eyebrow,
        typography::EYEBROW,
        pal.ink_2,
        RectF::new(x, y, w, 22.0),
        TextAlign::Left,
        false,
        false,
    );

    // 2) Hero Figure: 96pt/500 Medium Ink + 38pt/500 Ink 2 `%` on the same baseline (`DESIGN.md` §3)
    let fig_tok = if compact {
        typography::HERO_FIGURE_COMPACT
    } else {
        typography::HERO_FIGURE
    };
    let unit_tok = if compact {
        typography::HERO_UNIT_COMPACT
    } else {
        typography::HERO_UNIT
    };
    let fig_y = y + 10.0;
    let (_, fig_h) =
        d2d.draw_split_figure(rt, digits, "%", fig_tok, unit_tok, pal.ink, pal.ink_2, x, fig_y);

    // 3) Statement: 20pt/600 Ink
    let st_y = fig_y + fig_h * 0.94 + 2.0;
    d2d.draw_text(
        rt,
        statement,
        typography::STATEMENT,
        pal.ink,
        RectF::new(x, st_y, w, 28.0),
        TextAlign::Left,
        false,
        false,
    );

    // 4) Context Note: 15pt/400 Ink 2
    let note_y = st_y + 27.0;
    let (_, note_h) = d2d.measure_text(note, typography::SUB_LINE, w, true);
    d2d.draw_text(
        rt,
        note,
        typography::SUB_LINE,
        pal.ink_2,
        RectF::new(x, note_y, w, note_h.max(20.0)),
        TextAlign::Left,
        false,
        true,
    );

    note_y + note_h.max(20.0)
}

fn draw_battery_progress_panel(
    st: &AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    rect: RectF,
    clear_glass: bool,
    breathe: f32,
) {
    // Radius 28pt hero/chart panel (`DESIGN.md` §4: first panel uses clear glass over horizon!)
    d2d.draw_glass_surface(rt, pal, rect, radius::HERO_PANEL, clear_glass, 1.0);

    let pad_x = spacing::PANEL_PAD_X;
    let inner_w = rect.w - pad_x * 2.0;

    // Header line: title at left (15pt/600 Ink), live config summary at right (14pt Ink 2)
    d2d.draw_text(
        rt,
        "电量刻度",
        typography::SECTION_LABEL,
        pal.ink,
        RectF::new(rect.x + pad_x, rect.y + 16.0, inner_w * 0.45, 22.0),
        TextAlign::Left,
        true,
        false,
    );

    let right_summary = format!(
        "{} DPI · {} Hz",
        st.settings.dpi_stages[st.settings.active_dpi_index.min(5)],
        st.settings.rate_hz
    );
    d2d.draw_text(
        rt,
        &right_summary,
        typography::SUB_LINE,
        pal.ink_2,
        RectF::new(
            rect.x + pad_x + inner_w * 0.45,
            rect.y + 16.0,
            inner_w * 0.55,
            22.0,
        ),
        TextAlign::Right,
        true,
        false,
    );

    // Progress ribbon + dotted future line + Signature Now Marker (`DESIGN.md` §4 Charts)
    let track_y = rect.y + 62.0;
    let track_rect = RectF::new(
        rect.x + pad_x,
        track_y,
        inner_w,
        spacing::PROGRESS_TRACK_H,
    );
    d2d.draw_solid_rounded(rt, track_rect, radius::TRACK, pal.well);

    let frac = if st.battery.success && st.battery.percent >= 0 {
        (st.display_figure / 100.0).clamp(0.0, 1.0)
    } else {
        0.0
    };

    // Dotted "future" stroke along remaining track
    let tip_x = track_rect.x + (track_rect.w * frac).clamp(4.0, track_rect.w - 4.0);
    if frac < 0.96 {
        if let Some(dot_b) = d2d.solid(rt, pal.ink_3) {
            unsafe {
                rt.DrawLine(
                    D2D_POINT_2F {
                        x: tip_x + 12.0,
                        y: track_rect.cy(),
                    },
                    D2D_POINT_2F {
                        x: track_rect.right() - 6.0,
                        y: track_rect.cy(),
                    },
                    &dot_b,
                    2.0,
                    Some(&d2d.dotted_stroke),
                );
            }
        }
    }

    if frac > 0.005 {
        let fill_w = (track_rect.w * frac).max(spacing::PROGRESS_TRACK_H);
        let fill_rect = RectF::new(track_rect.x, track_rect.y, fill_w, track_rect.h);
        d2d.draw_solid_rounded(rt, fill_rect, radius::TRACK, pal.tint);
    }

    if st.battery.success && st.battery.percent >= 0 {
        d2d.draw_now_marker(rt, pal, tip_x, track_rect.cy(), breathe);
    }

    // Hairline baseline above 3-column Stamps (`DESIGN.md` §4 Stamps)
    let sep_y = rect.y + 96.0;
    d2d.draw_hairline(rt, pal, rect.x + pad_x, sep_y, rect.right() - pad_x);

    let power_val = if st.battery.stale || !st.battery.success {
        "休眠中"
    } else if st.battery.is_full() {
        "已充满"
    } else if st.battery.charging() {
        "充电中"
    } else {
        "正常放电"
    };
    let sync_val = if st.battery.updated_hms.is_empty() {
        "--"
    } else {
        st.battery.updated_hms.as_str()
    };
    let stamps = [
        ("电源状态", power_val, TextAlign::Left),
        ("连接通道", st.battery.mode.short_label(), TextAlign::Center),
        ("上次同步", sync_val, TextAlign::Right),
    ];

    let col_w = inner_w / 3.0;
    for (i, &(lbl, val, align)) in stamps.iter().enumerate() {
        let sx = rect.x + pad_x + (i as f32) * col_w;
        d2d.draw_text(
            rt,
            lbl,
            typography::STAMP_LABEL,
            pal.ink_2,
            RectF::new(sx, sep_y + 11.0, col_w, 18.0),
            align,
            false,
            false,
        );
        d2d.draw_text(
            rt,
            val,
            typography::STAMP_VALUE,
            pal.ink,
            RectF::new(sx, sep_y + 30.0, col_w, 22.0),
            align,
            false,
            false,
        );
    }
}

fn draw_refresh_panel(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    x: f32,
    y: f32,
    w: f32,
) -> f32 {
    // Section eyebrow label (`DESIGN.md` §4: 15pt/600 Ink 2, 18pt left inset, 8pt below)
    d2d.draw_text(
        rt,
        "轮询与刷新",
        typography::SECTION_LABEL,
        pal.ink_2,
        RectF::new(x + 18.0, y, w - 36.0, 20.0),
        TextAlign::Left,
        false,
        false,
    );

    let py = y + 26.0;
    let ph = 152.0;
    let panel = RectF::new(x, py, w, ph);
    d2d.draw_glass_surface(rt, pal, panel, radius::PANEL, false, 1.0);

    let pad_x = spacing::PANEL_PAD_X;
    let inner_w = w - pad_x * 2.0;

    d2d.draw_text(
        rt,
        "自动刷新间隔",
        typography::ROW_TITLE,
        pal.ink,
        RectF::new(x + pad_x, py + 14.0, inner_w * 0.6, 22.0),
        TextAlign::Left,
        true,
        false,
    );
    d2d.draw_text(
        rt,
        &format!("每 {} 秒", st.settings.refresh_seconds),
        typography::SUB_LINE,
        pal.ink_2,
        RectF::new(x + pad_x + inner_w * 0.6, py + 14.0, inner_w * 0.4, 22.0),
        TextAlign::Right,
        true,
        false,
    );

    // Native Segmented Control (`32pt` capsule track in `well`, raised white pill inset `2pt`)
    let seg_rect = RectF::new(x + pad_x, py + 44.0, inner_w, spacing::SEGMENTED_H);
    let sel_idx = REFRESH_INTERVALS
        .iter()
        .position(|&s| s == st.settings.refresh_seconds)
        .unwrap_or(1);
    draw_segmented_control(
        st,
        d2d,
        rt,
        pal,
        seg_rect,
        &["15 秒", "30 秒", "90 秒"],
        sel_idx,
        |i| UiAction::SetRefreshInterval(REFRESH_INTERVALS[i]),
    );

    // Single Primary Capsule Button (`50pt`, fill `#F2C97A` glow, `#111113` ink label!)
    let btn_rect = RectF::new(x + pad_x, py + 88.0, inner_w, spacing::PRIMARY_BTN_H);
    let btn_label = if st.monitor.is_busy() {
        "正在同步电量…"
    } else {
        "立即刷新电量"
    };
    draw_primary_glow_button(
        st,
        d2d,
        rt,
        pal,
        btn_rect,
        btn_label,
        Some(IconKind::Refresh),
        UiAction::RefreshBattery,
    );

    py + ph
}

fn draw_device_details_panel(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    x: f32,
    y: f32,
    w: f32,
) -> f32 {
    d2d.draw_text(
        rt,
        "设备与提醒",
        typography::SECTION_LABEL,
        pal.ink_2,
        RectF::new(x + 18.0, y, w - 36.0, 20.0),
        TextAlign::Left,
        false,
        false,
    );

    let py = y + 26.0;
    let ph = spacing::LIST_PANEL_PAD_Y * 2.0 + spacing::ROW_SINGLE * 2.0;
    let panel = RectF::new(x, py, w, ph);
    d2d.draw_glass_surface(rt, pal, panel, radius::PANEL, false, 1.0);

    let id_val = if !st.battery.vendor_id.is_empty() {
        format!("{}:{}", st.battery.vendor_id, st.battery.product_id)
    } else {
        "3837:100B".to_string()
    };

    let row1 = RectF::new(x, py + spacing::LIST_PANEL_PAD_Y, w, spacing::ROW_SINGLE);
    draw_list_row(
        d2d,
        rt,
        pal,
        row1,
        IconKind::ChipId,
        "设备编号",
        None,
        Some(&id_val),
        false,
        false,
    );
    d2d.draw_hairline(
        rt,
        pal,
        x + spacing::ROW_HAIRLINE_INSET,
        row1.bottom(),
        panel.right(),
    );

    let row2 = RectF::new(x, row1.bottom(), w, spacing::ROW_SINGLE);
    let alert_val = if st.settings.low_battery_alert {
        format!("已开启 · ≤ {}%", st.settings.alert_threshold)
    } else {
        "已关闭".to_string()
    };
    let is_low_now = st.settings.low_battery_alert
        && st.battery.success
        && !st.battery.stale
        && !st.battery.charging()
        && st.battery.percent <= st.settings.alert_threshold;

    if st.hovered_action == Some(UiAction::JumpToAlertSettings) {
        d2d.draw_solid_rounded(
            rt,
            row2.inset(6.0, 2.0),
            radius::RIBBON,
            pal.well.with_alpha(0.55),
        );
    }
    draw_list_row(
        d2d,
        rt,
        pal,
        row2,
        IconKind::Bell,
        "低电量提醒",
        None,
        Some(&alert_val),
        true,
        is_low_now,
    );
    register_hit(st, row2, UiAction::JumpToAlertSettings);

    py + ph
}

// ---------------- Tab 1: Mouse Studio (`鼠标调校` — Quiet Large-Title Screen) ----------------

#[allow(clippy::too_many_arguments)]
fn draw_mouse_studio_screen(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    cx: f32,
    cw: f32,
    vh: f32,
    wide: bool,
) {
    let scroll = st.scroll_y[1];
    let mut y = spacing::TOOLBAR_TOP + spacing::TOOLBAR_H + 14.0 - scroll;

    // 34pt Bold Large Title (`DESIGN.md` §3 & §4 Navigation)
    d2d.draw_text(
        rt,
        "鼠标调校",
        typography::LARGE_TITLE,
        pal.ink,
        RectF::new(cx, y, cw, 40.0),
        TextAlign::Left,
        false,
        false,
    );
    y += 46.0;

    if wide {
        let gap = 18.0;
        let left_w = (cw * 0.43).floor();
        let right_w = cw - left_w - gap;
        let right_x = cx + left_w + gap;

        let mut ly = y;
        ly = draw_mouse_sync_shortcut(st, d2d, rt, pal, cx, ly, left_w);
        ly += spacing::PANEL_GAP;
        ly = draw_polling_rate_section(st, d2d, rt, pal, cx, ly, left_w);

        let ry = draw_dpi_studio_section(st, d2d, rt, pal, right_x, y, right_w);

        let bottom = ly.max(ry);
        st.max_scroll_y[1] = ((bottom + scroll + spacing::BOTTOM_CONTENT_CLEARANCE) - vh).max(0.0);
    } else {
        let mut cy = y;
        cy = draw_mouse_sync_shortcut(st, d2d, rt, pal, cx, cy, cw);
        cy += spacing::PANEL_GAP;
        cy = draw_dpi_studio_section(st, d2d, rt, pal, cx, cy, cw);
        cy += spacing::PANEL_GAP;
        cy = draw_polling_rate_section(st, d2d, rt, pal, cx, cy, cw);

        st.max_scroll_y[1] = ((cy + scroll + spacing::BOTTOM_CONTENT_CLEARANCE) - vh).max(0.0);
    }
}

fn draw_mouse_sync_shortcut(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    x: f32,
    y: f32,
    w: f32,
) -> f32 {
    d2d.draw_text(
        rt,
        "设备同步",
        typography::SECTION_LABEL,
        pal.ink_2,
        RectF::new(x + 18.0, y, w - 36.0, 20.0),
        TextAlign::Left,
        false,
        false,
    );

    // Single-Row Shortcut Panel (`DESIGN.md` §4: radius 24pt, 72pt tall, 22pt amber glyph)
    let rect = RectF::new(x, y + 26.0, w, spacing::SINGLE_ROW_PANEL_H);
    let (sc, op) = action_scale_opacity(st, UiAction::SyncMouseConfig);
    let status_txt = st.mouse_ui.status.clone();
    let is_err = st.mouse_ui.status_is_error;

    d2d.with_scale(rt, rect.cx(), rect.cy(), sc, || {
        d2d.draw_glass_surface(rt, pal, rect, radius::SINGLE_ROW_PANEL, false, op);

        if let Some(ab) = d2d.solid(rt, pal.tint) {
            draw_icon(
                rt,
                &d2d.d2d_factory,
                Some(&d2d.round_stroke),
                IconKind::Refresh,
                rect.x + spacing::PANEL_PAD_X + 15.0,
                rect.cy(),
                21.0,
                &ab,
                2.0,
            );
        }

        let tx = rect.x + spacing::ROW_HAIRLINE_INSET;
        let tw = rect.w - spacing::ROW_HAIRLINE_INSET - 36.0;
        d2d.draw_text(
            rt,
            "重新读取鼠标配置",
            typography::ROW_TITLE_STRONG,
            pal.ink,
            RectF::new(tx, rect.y + 13.0, tw, 22.0),
            TextAlign::Left,
            false,
            false,
        );
        d2d.draw_text(
            rt,
            &status_txt,
            typography::SUB_LINE,
            if is_err { pal.error } else { pal.ink_2 },
            RectF::new(tx, rect.y + 37.0, tw, 20.0),
            TextAlign::Left,
            false,
            false,
        );

        if let Some(cb) = d2d.solid(rt, pal.ink_3) {
            draw_icon(
                rt,
                &d2d.d2d_factory,
                Some(&d2d.round_stroke),
                IconKind::ChevronRight,
                rect.right() - 22.0,
                rect.cy(),
                13.0,
                &cb,
                1.8,
            );
        }
    });
    register_hit(st, rect, UiAction::SyncMouseConfig);

    rect.bottom()
}

fn draw_dpi_studio_section(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    x: f32,
    y: f32,
    w: f32,
) -> f32 {
    d2d.draw_text(
        rt,
        "DPI 档位（点击切换激活档）",
        typography::SECTION_LABEL,
        pal.ink_2,
        RectF::new(x + 18.0, y, w - 36.0, 20.0),
        TextAlign::Left,
        false,
        false,
    );

    // 2×3 Native Stat Tiles (`DESIGN.md` §4 Stat Tiles: radius 24pt, 34pt/500 medium figure + unit!)
    let mut cy = y + 26.0;
    let tile_gap = 12.0;
    let cols = if w >= 432.0 { 3usize } else { 2usize };
    let rows = 6 / cols;
    let tile_w = (w - tile_gap * ((cols - 1) as f32)) / (cols as f32);
    let tile_h = 84.0;

    for r in 0..rows {
        for c in 0..cols {
            let idx = r * cols + c;
            let tx = x + (c as f32) * (tile_w + tile_gap);
            let ty = cy + (r as f32) * (tile_h + tile_gap);
            let tr = RectF::new(tx, ty, tile_w, tile_h);
            let selected = idx == st.mouse_ui.active_dpi_index;
            let act = UiAction::SelectDpiStage(idx);
            let (sc, op) = action_scale_opacity(st, act);
            let val_txt = st.mouse_ui.stages_text[idx].clone();

            d2d.with_scale(rt, tr.cx(), tr.cy(), sc, || {
                d2d.draw_glass_surface(rt, pal, tr, radius::TILE, false, op);

                let lbl = if selected {
                    format!("档位 {} · 当前", idx + 1)
                } else {
                    format!("档位 {}", idx + 1)
                };
                d2d.draw_text(
                    rt,
                    &lbl,
                    typography::STAMP_LABEL,
                    if selected { pal.tint } else { pal.ink_2 },
                    RectF::new(tr.x + 16.0, tr.y + 12.0, tr.w - 38.0, 18.0),
                    TextAlign::Left,
                    false,
                    false,
                );
                if selected {
                    if let Some(ab) = d2d.solid(rt, pal.tint) {
                        draw_icon(
                            rt,
                            &d2d.d2d_factory,
                            Some(&d2d.round_stroke),
                            IconKind::Checkmark,
                            tr.right() - 20.0,
                            tr.y + 20.0,
                            13.0,
                            &ab,
                            1.85,
                        );
                    }
                }

                let disp = if val_txt.is_empty() { "—" } else { &val_txt };
                let (fig_t, unit_t) = if disp.len() >= 5 {
                    (typography::TILE_FIGURE_COMPACT, typography::TILE_UNIT_COMPACT)
                } else {
                    (typography::TILE_FIGURE, typography::TILE_UNIT)
                };
                d2d.draw_split_figure(
                    rt,
                    disp,
                    "DPI",
                    fig_t,
                    unit_t,
                    pal.ink,
                    pal.ink_2,
                    tr.x + 16.0,
                    tr.y + if disp.len() >= 5 { 38.0 } else { 34.0 },
                );
            });
            register_hit(st, tr, act);
        }
    }
    cy += (rows as f32) * tile_h + ((rows - 1) as f32) * tile_gap + spacing::RELATED_PANEL_GAP;

    // Active Stage Presets + Inline Form Row + Primary Glow Write Button (`radius 26pt` panel)
    let ph = 204.0;
    let panel = RectF::new(x, cy, w, ph);
    d2d.draw_glass_surface(rt, pal, panel, radius::PANEL, false, 1.0);

    let pad_x = spacing::PANEL_PAD_X;
    let inner_w = w - pad_x * 2.0;
    let active_idx = st.mouse_ui.active_dpi_index;
    let cur_val = st.mouse_ui.stage_val(active_idx);

    d2d.draw_text(
        rt,
        &format!("档位 {} 快捷预设", active_idx + 1),
        typography::STAMP_LABEL,
        pal.ink_2,
        RectF::new(x + pad_x, cy + 12.0, inner_w, 18.0),
        TextAlign::Left,
        false,
        false,
    );

    // Row 1 of preset capsule chips (`28pt` tall)
    draw_chip_row(
        st,
        d2d,
        rt,
        pal,
        x + pad_x,
        cy + 33.0,
        inner_w,
        &DPI_PRESETS_ROW1,
        cur_val,
        !st.mouse_ui.editing_custom,
        |v| format!("{v}"),
        UiAction::SelectDpiPreset,
    );
    // Row 2 of preset capsule chips
    draw_chip_row(
        st,
        d2d,
        rt,
        pal,
        x + pad_x,
        cy + 66.0,
        inner_w,
        &DPI_PRESETS_ROW2,
        cur_val,
        !st.mouse_ui.editing_custom,
        |v| format!("{v}"),
        UiAction::SelectDpiPreset,
    );

    d2d.draw_hairline(rt, pal, x + pad_x, cy + 102.0, panel.right() - pad_x);

    // Inline Form-Field Row (`DESIGN.md` §4 Form fields: unboxed value with amber caret + step chips)
    let form_y = cy + 106.0;
    d2d.draw_text(
        rt,
        "自定义数值",
        typography::ROW_TITLE,
        pal.ink,
        RectF::new(x + pad_x, form_y, inner_w * 0.44, 34.0),
        TextAlign::Left,
        true,
        false,
    );

    let step_w = 48.0;
    let plus_rect = RectF::new(panel.right() - pad_x - step_w, form_y + 3.0, step_w, 28.0);
    let val_w = 82.0;
    let val_rect = RectF::new(plus_rect.x - 6.0 - val_w, form_y + 3.0, val_w, 28.0);
    let minus_rect = RectF::new(val_rect.x - 6.0 - step_w, form_y + 3.0, step_w, 28.0);

    draw_small_capsule_chip(
        st,
        d2d,
        rt,
        pal,
        minus_rect,
        "-100",
        false,
        UiAction::StepCustomDpi(-100),
    );
    draw_small_capsule_chip(
        st,
        d2d,
        rt,
        pal,
        plus_rect,
        "+100",
        false,
        UiAction::StepCustomDpi(100),
    );

    // Clickable unboxed tabular DPI input field (`well` subtle pill when editing + amber caret)
    let editing = st.mouse_ui.editing_custom;
    d2d.draw_solid_rounded(
        rt,
        val_rect,
        radius::FULL,
        if editing {
            pal.segment_pill
        } else {
            pal.well.with_alpha(0.65)
        },
    );
    let raw_txt = st.mouse_ui.stages_text[active_idx].clone();
    let display_input = if editing {
        format!("{raw_txt}|")
    } else {
        raw_txt
    };
    d2d.draw_text(
        rt,
        &display_input,
        typography::STAMP_VALUE,
        if editing { pal.tint } else { pal.ink },
        val_rect,
        TextAlign::Center,
        true,
        false,
    );
    register_hit(st, val_rect, UiAction::FocusCustomDpiInput);

    // Single Primary Glow Capsule Button on Tab 1
    let btn_rect = RectF::new(x + pad_x, cy + 144.0, inner_w, spacing::PRIMARY_BTN_H);
    let write_lbl = if st.mouse_ui.busy {
        "正在同步板载内存…".to_string()
    } else {
        format!("写入 DPI（激活档位 {}）", active_idx + 1)
    };
    draw_primary_glow_button(
        st,
        d2d,
        rt,
        pal,
        btn_rect,
        &write_lbl,
        None,
        UiAction::WriteDpi,
    );

    panel.bottom()
}

fn draw_polling_rate_section(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    x: f32,
    y: f32,
    w: f32,
) -> f32 {
    d2d.draw_text(
        rt,
        "回报率（有线与 2.4G 同步生效）",
        typography::SECTION_LABEL,
        pal.ink_2,
        RectF::new(x + 18.0, y, w - 36.0, 20.0),
        TextAlign::Left,
        false,
        false,
    );

    let py = y + 26.0;
    let ph = 166.0;
    let panel = RectF::new(x, py, w, ph);
    d2d.draw_glass_surface(rt, pal, panel, radius::PANEL, false, 1.0);

    let pad_x = spacing::PANEL_PAD_X;
    let inner_w = w - pad_x * 2.0;
    let chip_gap = 8.0;
    let chip_w = (inner_w - chip_gap * 2.0) / 3.0;
    let chip_h = 36.0;

    for r in 0..2 {
        for c in 0..3 {
            let idx = r * 3 + c;
            let hz = RATE_HZ[idx];
            let cr = RectF::new(
                x + pad_x + (c as f32) * (chip_w + chip_gap),
                py + 16.0 + (r as f32) * (chip_h + 8.0),
                chip_w,
                chip_h,
            );
            let selected = idx == st.mouse_ui.rate_index;
            let lbl = format!("{hz} Hz");
            let act = UiAction::SelectPollingRate(idx);
            draw_small_capsule_chip(st, d2d, rt, pal, cr, &lbl, selected, act);
        }
    }

    // Secondary Glass Capsule Button (`DESIGN.md` §4: glass capsule + ink label — only 1 glow button per screen!)
    let btn_rect = RectF::new(x + pad_x, py + 104.0, inner_w, spacing::PRIMARY_BTN_H);
    let sel_hz = RATE_HZ[st.mouse_ui.rate_index.min(5)];
    let btn_txt = if st.mouse_ui.busy {
        "正在写入…".to_string()
    } else {
        format!("写入回报率（{sel_hz} Hz）")
    };
    draw_secondary_glass_button(st, d2d, rt, pal, btn_rect, &btn_txt, UiAction::WritePollingRate);

    panel.bottom()
}

// ---------------- Tab 2: Settings (`设置` — Quiet Large-Title Screen) ----------------

#[allow(clippy::too_many_arguments)]
fn draw_settings_screen(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    cx: f32,
    cw: f32,
    vh: f32,
    wide: bool,
) {
    let scroll = st.scroll_y[2];
    let mut y = spacing::TOOLBAR_TOP + spacing::TOOLBAR_H + 14.0 - scroll;

    d2d.draw_text(
        rt,
        "设置",
        typography::LARGE_TITLE,
        pal.ink,
        RectF::new(cx, y, cw, 40.0),
        TextAlign::Left,
        false,
        false,
    );
    y += 46.0;

    if wide {
        let gap = 18.0;
        let col_w = (cw - gap) * 0.5;
        let right_x = cx + col_w + gap;

        let ly = draw_appearance_general_panel(st, d2d, rt, pal, cx, y, col_w);

        let mut ry = y;
        ry = draw_low_battery_alert_panel(st, d2d, rt, pal, right_x, ry, col_w);
        ry += spacing::PANEL_GAP;
        ry = draw_about_updates_panel(st, d2d, rt, pal, right_x, ry, col_w);
        ry += spacing::PANEL_GAP;
        ry = draw_exit_panel(st, d2d, rt, pal, right_x, ry, col_w);

        let bottom = ly.max(ry);
        st.max_scroll_y[2] = ((bottom + scroll + spacing::BOTTOM_CONTENT_CLEARANCE) - vh).max(0.0);
    } else {
        let mut cy = y;
        cy = draw_appearance_general_panel(st, d2d, rt, pal, cx, cy, cw);
        cy += spacing::PANEL_GAP;
        cy = draw_low_battery_alert_panel(st, d2d, rt, pal, cx, cy, cw);
        cy += spacing::PANEL_GAP;
        cy = draw_about_updates_panel(st, d2d, rt, pal, cx, cy, cw);
        cy += spacing::PANEL_GAP;
        cy = draw_exit_panel(st, d2d, rt, pal, cx, cy, cw);

        st.max_scroll_y[2] = ((cy + scroll + spacing::BOTTOM_CONTENT_CLEARANCE) - vh).max(0.0);
    }
}

fn draw_appearance_general_panel(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    x: f32,
    y: f32,
    w: f32,
) -> f32 {
    d2d.draw_text(
        rt,
        "外观与常规",
        typography::SECTION_LABEL,
        pal.ink_2,
        RectF::new(x + 18.0, y, w - 36.0, 20.0),
        TextAlign::Left,
        false,
        false,
    );

    let py = y + 26.0;
    let head_h = 84.0;
    let ph = head_h + spacing::ROW_TWO_LINE * 2.0 + 4.0;
    let panel = RectF::new(x, py, w, ph);
    d2d.draw_glass_surface(rt, pal, panel, radius::PANEL, false, 1.0);

    let pad_x = spacing::PANEL_PAD_X;
    let inner_w = w - pad_x * 2.0;

    d2d.draw_text(
        rt,
        "界面外观",
        typography::ROW_TITLE,
        pal.ink,
        RectF::new(x + pad_x, py + 12.0, inner_w, 22.0),
        TextAlign::Left,
        true,
        false,
    );
    let theme_idx = match st.settings.theme_mode.as_str() {
        "light" => 1,
        "dark" => 2,
        _ => 0,
    };
    draw_segmented_control(
        st,
        d2d,
        rt,
        pal,
        RectF::new(x + pad_x, py + 40.0, inner_w, spacing::SEGMENTED_H),
        &["跟随系统", "浅色", "深色"],
        theme_idx,
        UiAction::SetThemeMode,
    );
    d2d.draw_hairline(
        rt,
        pal,
        x + spacing::ROW_HAIRLINE_INSET,
        py + head_h,
        panel.right(),
    );

    let row1 = RectF::new(x, py + head_h, w, spacing::ROW_TWO_LINE);
    draw_toggle_row(
        st,
        d2d,
        rt,
        pal,
        row1,
        IconKind::Rocket,
        "开机静默自启",
        Some("开机自动驻留托盘，不弹出主窗口"),
        st.settings.auto_start,
        UiAction::ToggleAutoStart,
    );
    d2d.draw_hairline(
        rt,
        pal,
        x + spacing::ROW_HAIRLINE_INSET,
        row1.bottom(),
        panel.right(),
    );

    let row2 = RectF::new(x, row1.bottom(), w, spacing::ROW_TWO_LINE);
    draw_toggle_row(
        st,
        d2d,
        rt,
        pal,
        row2,
        IconKind::TrayGrid,
        "托盘显示电量数字",
        Some("关闭后托盘仅展示休眠图标"),
        st.settings.show_percent_in_tray,
        UiAction::ToggleTrayPercent,
    );

    panel.bottom()
}

fn draw_low_battery_alert_panel(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    x: f32,
    y: f32,
    w: f32,
) -> f32 {
    d2d.draw_text(
        rt,
        "低电量提醒",
        typography::SECTION_LABEL,
        pal.ink_2,
        RectF::new(x + 18.0, y, w - 36.0, 20.0),
        TextAlign::Left,
        false,
        false,
    );

    let py = y + 26.0;
    let enabled = st.settings.low_battery_alert;
    let ph = if enabled {
        spacing::ROW_SINGLE + 86.0
    } else {
        spacing::ROW_SINGLE + 8.0
    };
    let panel = RectF::new(x, py, w, ph);
    d2d.draw_glass_surface(rt, pal, panel, radius::PANEL, false, 1.0);

    let row1 = RectF::new(x, py + 4.0, w, spacing::ROW_SINGLE);
    draw_toggle_row(
        st,
        d2d,
        rt,
        pal,
        row1,
        IconKind::Bell,
        "开启低电量提醒",
        None,
        enabled,
        UiAction::ToggleLowBatteryAlert,
    );

    if enabled {
        d2d.draw_hairline(
            rt,
            pal,
            x + spacing::ROW_HAIRLINE_INSET,
            row1.bottom(),
            panel.right(),
        );
        let pad_x = spacing::PANEL_PAD_X;
        let inner_w = w - pad_x * 2.0;
        let cur_th = st.settings.alert_threshold;

        d2d.draw_text(
            rt,
            &format!("提醒阈值 · ≤ {cur_th}%（充电或回升后自动恢复待命）"),
            typography::STAMP_LABEL,
            pal.ink_2,
            RectF::new(x + pad_x, row1.bottom() + 10.0, inner_w, 18.0),
            TextAlign::Left,
            false,
            false,
        );

        draw_chip_row(
            st,
            d2d,
            rt,
            pal,
            x + pad_x,
            row1.bottom() + 34.0,
            inner_w,
            &ALERT_THRESHOLDS,
            cur_th,
            true,
            |v| format!("{v}%"),
            UiAction::SetAlertThreshold,
        );
    }

    panel.bottom()
}

fn draw_about_updates_panel(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    x: f32,
    y: f32,
    w: f32,
) -> f32 {
    d2d.draw_text(
        rt,
        "更新与关于",
        typography::SECTION_LABEL,
        pal.ink_2,
        RectF::new(x + 18.0, y, w - 36.0, 20.0),
        TextAlign::Left,
        false,
        false,
    );

    let has_new = st.update_info.available && !st.update_info.latest_version.is_empty();
    let rows_count = if has_new { 3 } else { 2 };
    let py = y + 26.0;
    let ph = spacing::LIST_PANEL_PAD_Y * 2.0 + (rows_count as f32) * spacing::ROW_TWO_LINE;
    let panel = RectF::new(x, py, w, ph);
    d2d.draw_glass_surface(rt, pal, panel, radius::PANEL, false, 1.0);

    let row1 = RectF::new(x, py + spacing::LIST_PANEL_PAD_Y, w, spacing::ROW_TWO_LINE);
    draw_toggle_row(
        st,
        d2d,
        rt,
        pal,
        row1,
        IconKind::CloudUpdate,
        "自动检查更新",
        Some("启动时静默检查 GitHub Releases 新版本"),
        st.settings.check_updates,
        UiAction::ToggleCheckUpdates,
    );
    d2d.draw_hairline(
        rt,
        pal,
        x + spacing::ROW_HAIRLINE_INSET,
        row1.bottom(),
        panel.right(),
    );

    // About Row with 30pt 8pt-radius app icon (`DESIGN.md` §4: 30pt circle or 8pt-radius square in icon column)
    let row2 = RectF::new(x, row1.bottom(), w, spacing::ROW_TWO_LINE);
    if st.hovered_action == Some(UiAction::OpenAboutSheet) {
        d2d.draw_solid_rounded(
            rt,
            row2.inset(6.0, 2.0),
            radius::RIBBON,
            pal.well.with_alpha(0.55),
        );
    }
    let ver_str = format!("v{APP_VERSION}");
    draw_list_row(
        d2d,
        rt,
        pal,
        row2,
        IconKind::InfoCircle,
        APP_NAME,
        Some("点击查看版本更新日志"),
        Some(&ver_str),
        true,
        false,
    );
    register_hit(st, row2, UiAction::OpenAboutSheet);

    if has_new {
        d2d.draw_hairline(
            rt,
            pal,
            x + spacing::ROW_HAIRLINE_INSET,
            row2.bottom(),
            panel.right(),
        );
        let row3 = RectF::new(x, row2.bottom(), w, spacing::ROW_TWO_LINE);
        if st.hovered_action == Some(UiAction::OpenReleaseUrl) {
            d2d.draw_solid_rounded(
                rt,
                row3.inset(6.0, 2.0),
                radius::RIBBON,
                pal.well.with_alpha(0.55),
            );
        }
        let upd_title = format!("发现新版本 {}", st.update_info.latest_version);
        draw_list_row(
            d2d,
            rt,
            pal,
            row3,
            IconKind::ExternalLink,
            &upd_title,
            Some("前往 GitHub Releases 下载更新"),
            None,
            true,
            true, // Current action row highlighted in amber (`DESIGN.md` §4 Current row!)
        );
        register_hit(st, row3, UiAction::OpenReleaseUrl);
    }

    panel.bottom()
}

fn draw_exit_panel(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    x: f32,
    y: f32,
    w: f32,
) -> f32 {
    let rect = RectF::new(x, y, w, spacing::ROW_SINGLE);
    let (sc, op) = action_scale_opacity(st, UiAction::ExitApplication);
    d2d.with_scale(rt, rect.cx(), rect.cy(), sc, || {
        d2d.draw_glass_surface(rt, pal, rect, radius::SINGLE_ROW_PANEL, false, op);
        if let Some(eb) = d2d.solid(rt, pal.error) {
            draw_icon(
                rt,
                &d2d.d2d_factory,
                Some(&d2d.round_stroke),
                IconKind::PowerExit,
                rect.x + spacing::PANEL_PAD_X + 15.0,
                rect.cy(),
                18.0,
                &eb,
                1.9,
            );
        }
        d2d.draw_text(
            rt,
            "退出程序",
            typography::ROW_TITLE_STRONG,
            pal.ink,
            RectF::new(
                rect.x + spacing::ROW_HAIRLINE_INSET,
                rect.y,
                rect.w - 80.0,
                rect.h,
            ),
            TextAlign::Left,
            true,
            false,
        );
    });
    register_hit(st, rect, UiAction::ExitApplication);

    rect.bottom()
}

// ---------------- Floating Bottom Tab Bar + Detached Refresh Circle (`native.jpg`) ----------------

fn draw_floating_tab_bar(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    vw: f32,
    vh: f32,
) {
    // Bottom soft canvas fade ONLY when content actually scrolls beneath the floating tab bar
    let has_more_scroll = st.scroll_y[st.active_tab] + 2.0 < st.max_scroll_y[st.active_tab];
    if has_more_scroll {
        let fade_h = 58.0;
        if let Some(fade_b) = d2d.linear_gradient(
            rt,
            (0.0, vh - fade_h),
            (0.0, vh),
            &[
                (0.0, pal.canvas.with_alpha(0.0)),
                (0.65, pal.canvas.with_alpha(0.76)),
                (1.0, pal.canvas.with_alpha(0.94)),
            ],
        ) {
            unsafe {
                rt.FillRectangle(&RectF::new(0.0, vh - fade_h, vw, fade_h).to_d2d(), &fade_b);
            }
        }
    }

    let bar_w = spacing::TAB_BAR_CAPSULE_W;
    let bar_h = spacing::TAB_BAR_H;
    let circle_d = spacing::TAB_BAR_H;
    let group_w = bar_w + spacing::TAB_BAR_DETACHED_GAP + circle_d;
    let start_x = ((vw - group_w) * 0.5).max(16.0);
    let bar_y = vh - spacing::TAB_BAR_MARGIN_BOTTOM - bar_h;

    // 1) 62pt Floating Glass Capsule Tab Bar
    let bar_rect = RectF::new(start_x, bar_y, bar_w, bar_h);
    d2d.draw_glass_surface(rt, pal, bar_rect, radius::FULL, false, 1.0);

    // Sliding well-coloured (`#ECECE9` / `#2A2A2E`) selection pill (`inset 4pt`)
    let inner_w = bar_w - spacing::TAB_PILL_INSET * 2.0;
    let slot_w = inner_w / 3.0;
    let pill_x =
        bar_rect.x + spacing::TAB_PILL_INSET + st.tab_pill_pos.clamp(0.0, 2.0) * slot_w;
    let pill_rect = RectF::new(
        pill_x,
        bar_rect.y + spacing::TAB_PILL_INSET,
        slot_w,
        bar_h - spacing::TAB_PILL_INSET * 2.0,
    );
    d2d.draw_solid_rounded(rt, pill_rect, radius::FULL, pal.well);

    let tabs = [
        ("电量", IconKind::BatteryTab),
        ("鼠标", IconKind::MouseTab),
        ("设置", IconKind::SettingsTab),
    ];
    for (i, &(label, icon)) in tabs.iter().enumerate() {
        let slot_rect = RectF::new(
            bar_rect.x + spacing::TAB_PILL_INSET + (i as f32) * slot_w,
            bar_rect.y,
            slot_w,
            bar_h,
        );
        let selected = st.active_tab == i;
        let col = if selected { pal.tint } else { pal.ink };
        if let Some(b) = d2d.solid(rt, col) {
            draw_icon(
                rt,
                &d2d.d2d_factory,
                Some(&d2d.round_stroke),
                icon,
                slot_rect.cx(),
                slot_rect.y + 22.0,
                spacing::TAB_ICON_SIZE,
                &b,
                1.95,
            );
        }
        d2d.draw_text(
            rt,
            label,
            typography::TAB_LABEL,
            col,
            RectF::new(slot_rect.x, slot_rect.y + 38.0, slot_rect.w, 16.0),
            TextAlign::Center,
            false,
            false,
        );
        register_hit(st, slot_rect, UiAction::SelectTab(i));
    }

    // 2) Detached 62pt Floating Glass Circle 10pt to the right (`native.jpg` global quick refresh!)
    let detached_rect = RectF::new(
        bar_rect.right() + spacing::TAB_BAR_DETACHED_GAP,
        bar_y,
        circle_d,
        circle_d,
    );
    let (sc, op) = action_scale_opacity(st, UiAction::RefreshBattery);
    d2d.with_scale(rt, detached_rect.cx(), detached_rect.cy(), sc, || {
        d2d.draw_glass_surface(rt, pal, detached_rect, radius::FULL, false, op);
        let busy = st.monitor.is_busy();
        let glyph_col = if busy { pal.tint } else { pal.ink };
        if let Some(b) = d2d.solid(rt, glyph_col) {
            draw_icon(
                rt,
                &d2d.d2d_factory,
                Some(&d2d.round_stroke),
                IconKind::Refresh,
                detached_rect.cx(),
                detached_rect.cy(),
                22.0,
                &b,
                2.0,
            );
        }
    });
    register_hit(st, detached_rect, UiAction::RefreshBattery);
}

// ---------------- Native Glass Bottom Sheet (Version Changelog — `DESIGN.md` §4 Sheets) ----------------

fn draw_changelog_sheet(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    vw: f32,
    vh: f32,
) {
    let p = st.sheet_progress.clamp(0.0, 1.0);
    // Scrim backdrop (stronger in dark mode so background controls never bleed through sheet text)
    let scrim_alpha = if pal.is_dark { 0.62 } else { 0.30 };
    d2d.draw_solid_rounded(
        rt,
        RectF::new(0.0, 0.0, vw, vh),
        0.0,
        ColorToken::rgba(0, 0, 0, scrim_alpha * p),
    );

    let sheet_w = (vw - 32.0).min(520.0);
    let sheet_h = (vh * 0.78).min(520.0);
    let sx = (vw - sheet_w) * 0.5;
    let target_y = vh - sheet_h - 14.0;
    let sy = target_y + (1.0 - p) * (sheet_h * 0.35);
    let sheet_rect = RectF::new(sx, sy, sheet_w, sheet_h);

    // Click outside sheet closes it
    if sy > 0.0 {
        st.hit_zones.push(HitZone {
            rect: RectF::new(0.0, 0.0, vw, sy),
            action: UiAction::CloseAboutSheet,
        });
    }

    // Near-opaque frosted sheet backing (`DESIGN.md` §8 fallback without backdrop blur) + glass rim
    let sheet_backing = if pal.is_dark {
        ColorToken::rgba(32, 32, 36, 0.96)
    } else {
        ColorToken::rgba(250, 250, 248, 0.96)
    };
    d2d.draw_solid_rounded(rt, sheet_rect, radius::SHEET_TOP, sheet_backing);
    d2d.draw_glass_surface(rt, pal, sheet_rect, radius::SHEET_TOP, false, 0.40);

    // 36 × 5pt Ink 3 grabber (`DESIGN.md` §4 Sheets)
    d2d.draw_solid_rounded(
        rt,
        RectF::new(sheet_rect.cx() - 18.0, sheet_rect.y + 10.0, 36.0, 5.0),
        radius::FULL,
        pal.ink_3,
    );

    let pad_x = 22.0;
    let icon_r = RectF::new(sheet_rect.x + pad_x, sheet_rect.y + 26.0, 36.0, 36.0);
    d2d.draw_solid_rounded(rt, icon_r, radius::ROW_MEDIA, pal.well);
    if let Some(ab) = d2d.solid(rt, pal.tint) {
        draw_icon(
            rt,
            &d2d.d2d_factory,
            Some(&d2d.round_stroke),
            IconKind::MouseGlyph,
            icon_r.cx(),
            icon_r.cy(),
            20.0,
            &ab,
            1.9,
        );
    }

    d2d.draw_text(
        rt,
        APP_NAME,
        typography::ROW_TITLE_STRONG,
        pal.ink,
        RectF::new(icon_r.right() + 12.0, sheet_rect.y + 24.0, sheet_w - 130.0, 22.0),
        TextAlign::Left,
        false,
        false,
    );
    d2d.draw_text(
        rt,
        &format!("版本 v{APP_VERSION} · 原生 Rust 构建"),
        typography::STAMP_LABEL,
        pal.ink_2,
        RectF::new(icon_r.right() + 12.0, sheet_rect.y + 45.0, sheet_w - 130.0, 18.0),
        TextAlign::Left,
        false,
        false,
    );

    let close_r = RectF::new(sheet_rect.right() - pad_x - 34.0, sheet_rect.y + 26.0, 34.0, 34.0);
    d2d.draw_solid_rounded(rt, close_r, radius::FULL, pal.well);
    if let Some(cb) = d2d.solid(rt, pal.ink) {
        draw_icon(
            rt,
            &d2d.d2d_factory,
            Some(&d2d.round_stroke),
            IconKind::Close,
            close_r.cx(),
            close_r.cy(),
            15.0,
            &cb,
            1.8,
        );
    }
    st.hit_zones.push(HitZone {
        rect: close_r,
        action: UiAction::CloseAboutSheet,
    });

    d2d.draw_hairline(
        rt,
        pal,
        sheet_rect.x + pad_x,
        sheet_rect.y + 74.0,
        sheet_rect.right() - pad_x,
    );

    // Clipped scrollable changelog body
    let body_rect = RectF::new(
        sheet_rect.x + pad_x,
        sheet_rect.y + 84.0,
        sheet_w - pad_x * 2.0,
        sheet_h - 100.0,
    );
    unsafe {
        rt.PushAxisAlignedClip(&body_rect.to_d2d(), Default::default());
    }

    let mut cy = body_rect.y - st.sheet_scroll_y;
    for &(ver, items) in RECENT_CHANGES {
        d2d.draw_text(
            rt,
            &format!("v{ver}"),
            typography::SECTION_LABEL,
            if ver == APP_VERSION { pal.tint } else { pal.ink },
            RectF::new(body_rect.x, cy, body_rect.w, 22.0),
            TextAlign::Left,
            false,
            false,
        );
        cy += 24.0;
        for &bullet in items {
            let line = format!("·  {bullet}");
            let (_, h) = d2d.measure_text(&line, typography::SUB_LINE, body_rect.w, true);
            let line_h = h.max(19.0);
            if cy + line_h >= body_rect.y - 20.0 && cy <= body_rect.bottom() + 20.0 {
                d2d.draw_text(
                    rt,
                    &line,
                    typography::SUB_LINE,
                    pal.ink_2,
                    RectF::new(body_rect.x, cy, body_rect.w, line_h + 2.0),
                    TextAlign::Left,
                    false,
                    true,
                );
            }
            cy += line_h + 5.0;
        }
        cy += 10.0;
    }

    unsafe {
        rt.PopAxisAlignedClip();
    }

    let content_h = (cy + st.sheet_scroll_y) - body_rect.y;
    st.sheet_max_scroll_y = (content_h - body_rect.h).max(0.0);
}

// ---------------- Reusable `DESIGN.md` Component Primitives ----------------

#[allow(clippy::too_many_arguments)]
fn draw_list_row(
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    rect: RectF,
    icon: IconKind,
    title: &str,
    sub_line: Option<&str>,
    value: Option<&str>,
    chevron: bool,
    is_current_amber: bool,
) {
    let icon_cx = rect.x + spacing::PANEL_PAD_X + spacing::ROW_ICON_COL * 0.5;
    let icon_col = if is_current_amber { pal.tint } else { pal.ink_2 };
    if let Some(ib) = d2d.solid(rt, icon_col) {
        draw_icon(
            rt,
            &d2d.d2d_factory,
            Some(&d2d.round_stroke),
            icon,
            icon_cx,
            rect.cy(),
            spacing::ROW_ICON_SIZE,
            &ib,
            1.85,
        );
    }

    let text_x = rect.x + spacing::ROW_HAIRLINE_INSET;
    let right_edge = rect.right() - spacing::PANEL_PAD_X;
    let chevron_space = if chevron { 18.0 } else { 0.0 };

    let title_tok = if is_current_amber {
        typography::ROW_TITLE_STRONG
    } else {
        typography::ROW_TITLE
    };

    if let Some(sub) = sub_line {
        d2d.draw_text(
            rt,
            title,
            title_tok,
            pal.ink,
            RectF::new(text_x, rect.y + 11.0, (right_edge - text_x) * 0.72, 22.0),
            TextAlign::Left,
            false,
            false,
        );
        d2d.draw_text(
            rt,
            sub,
            typography::SUB_LINE,
            if is_current_amber { pal.tint } else { pal.ink_2 },
            RectF::new(text_x, rect.y + 34.0, right_edge - text_x - chevron_space, 20.0),
            TextAlign::Left,
            false,
            false,
        );
    } else {
        d2d.draw_text(
            rt,
            title,
            title_tok,
            pal.ink,
            RectF::new(text_x, rect.y, (right_edge - text_x) * 0.62, rect.h),
            TextAlign::Left,
            true,
            false,
        );
    }

    if let Some(val) = value {
        let val_tok = if is_current_amber {
            typography::ROW_TITLE_STRONG
        } else {
            typography::ROW_VALUE
        };
        let val_col = if is_current_amber { pal.ink } else { pal.ink_2 };
        d2d.draw_text(
            rt,
            val,
            val_tok,
            val_col,
            RectF::new(
                text_x + (right_edge - text_x) * 0.42,
                rect.y,
                (right_edge - text_x) * 0.58 - chevron_space,
                rect.h,
            ),
            TextAlign::Right,
            true,
            false,
        );
    }

    if chevron {
        if let Some(cb) = d2d.solid(rt, pal.ink_3) {
            draw_icon(
                rt,
                &d2d.d2d_factory,
                Some(&d2d.round_stroke),
                IconKind::ChevronRight,
                right_edge - 6.0,
                rect.cy(),
                13.0,
                &cb,
                1.8,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_toggle_row(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    rect: RectF,
    icon: IconKind,
    title: &str,
    sub_line: Option<&str>,
    checked: bool,
    action: UiAction,
) {
    if st.hovered_action == Some(action) {
        d2d.draw_solid_rounded(
            rt,
            rect.inset(6.0, 2.0),
            radius::RIBBON,
            pal.well.with_alpha(0.45),
        );
    }
    draw_list_row(
        d2d, rt, pal, rect, icon, title, sub_line, None, false, false,
    );

    // Native capsule toggle switch (46 × 28pt)
    let sw_w = 46.0;
    let sw_h = 28.0;
    let sw_rect = RectF::new(
        rect.right() - spacing::PANEL_PAD_X - sw_w,
        rect.cy() - sw_h * 0.5,
        sw_w,
        sw_h,
    );
    let track_col = if checked { pal.tint } else { pal.well };
    d2d.draw_solid_rounded(rt, sw_rect, radius::FULL, track_col);

    let thumb_r = 11.5;
    let thumb_cx = if checked {
        sw_rect.right() - 14.0
    } else {
        sw_rect.x + 14.0
    };
    let thumb_cy = sw_rect.cy();
    if let Some(tb) = d2d.solid(rt, ColorToken::hex(0xFFFFFF)) {
        unsafe {
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: thumb_cx,
                        y: thumb_cy,
                    },
                    radiusX: thumb_r,
                    radiusY: thumb_r,
                },
                &tb,
            );
        }
    }

    register_hit(st, rect, action);
}

#[allow(clippy::too_many_arguments)]
fn draw_segmented_control<F: Fn(usize) -> UiAction>(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    rect: RectF,
    options: &[&str],
    selected_idx: usize,
    make_action: F,
) {
    d2d.draw_solid_rounded(rt, rect, radius::FULL, pal.well);
    let n = options.len().max(1);
    let inner = rect.inset(spacing::SEGMENTED_INSET, spacing::SEGMENTED_INSET);
    let seg_w = inner.w / (n as f32);

    for (i, &lbl) in options.iter().enumerate() {
        let sr = RectF::new(inner.x + (i as f32) * seg_w, inner.y, seg_w, inner.h);
        let selected = i == selected_idx;
        if selected {
            d2d.draw_raised_pill(rt, pal, sr, radius::FULL, pal.segment_pill);
        }
        d2d.draw_text(
            rt,
            lbl,
            if selected {
                typography::SEGMENT_SELECTED
            } else {
                typography::SEGMENT_IDLE
            },
            pal.ink,
            sr,
            TextAlign::Center,
            true,
            false,
        );
        register_hit(st, sr, make_action(i));
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_chip_row<F1: Fn(i32) -> String, F2: Fn(i32) -> UiAction>(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    x: f32,
    y: f32,
    w: f32,
    values: &[i32],
    current: i32,
    allow_selected: bool,
    fmt_label: F1,
    make_action: F2,
) {
    let n = values.len().max(1);
    let gap = 6.0;
    let cw = (w - gap * ((n - 1) as f32)) / (n as f32);
    for (i, &v) in values.iter().enumerate() {
        let cr = RectF::new(x + (i as f32) * (cw + gap), y, cw, spacing::CHIP_H);
        let selected = allow_selected && v == current;
        let lbl = fmt_label(v);
        draw_small_capsule_chip(st, d2d, rt, pal, cr, &lbl, selected, make_action(v));
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_small_capsule_chip(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    rect: RectF,
    label: &str,
    selected: bool,
    action: UiAction,
) {
    let (sc, _) = action_scale_opacity(st, action);
    let hovered = st.hovered_action == Some(action);
    d2d.with_scale(rt, rect.cx(), rect.cy(), sc, || {
        if selected {
            d2d.draw_raised_pill(rt, pal, rect, radius::FULL, pal.segment_pill);
        } else {
            let fill = if hovered {
                pal.well.lerp(pal.ink_3, 0.16)
            } else {
                pal.well
            };
            d2d.draw_solid_rounded(rt, rect, radius::FULL, fill);
        }
        // DESIGN.md §4 Chips: "Selected: white fill with the segment shadow and ink text"
        let col = if selected { pal.ink } else { pal.ink_2 };
        let tok = if selected {
            typography::SEGMENT_SELECTED
        } else {
            typography::SEGMENT_IDLE
        };
        d2d.draw_text(rt, label, tok, col, rect, TextAlign::Center, true, false);
    });
    register_hit(st, rect, action);
}

#[allow(clippy::too_many_arguments)]
fn draw_primary_glow_button(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    rect: RectF,
    label: &str,
    leading_icon: Option<IconKind>,
    action: UiAction,
) {
    // DESIGN.md §4 Buttons Primary: full-width capsule, 50pt tall, fill glow `#F2C97A`,
    // label 17pt/600 ink `#111113` in BOTH appearances, faint glass rim. One per screen!
    let (sc, op) = action_scale_opacity(st, action);
    d2d.with_scale(rt, rect.cx(), rect.cy(), sc, || {
        d2d.draw_solid_rounded(rt, rect, radius::FULL, pal.glow.with_alpha(op));

        // Faint top-lit glass rim
        let rim = rect.inset(0.5, 0.5);
        if let Some(rb) = d2d.solid(rt, ColorToken::rgba(255, 255, 255, 0.55 * op)) {
            unsafe {
                rt.DrawRoundedRectangle(
                    &rim.rounded(radius::FULL),
                    &rb,
                    spacing::RIM_STROKE_PT,
                    Some(&d2d.round_stroke),
                );
            }
        }

        if let Some(kind) = leading_icon {
            let (tw, _) = d2d.measure_text(label, typography::ROW_TITLE_STRONG, rect.w, false);
            let total_w = 18.0 + 8.0 + tw;
            let start_x = rect.cx() - total_w * 0.5;
            if let Some(ib) = d2d.solid(rt, pal.on_glow_ink) {
                draw_icon(
                    rt,
                    &d2d.d2d_factory,
                    Some(&d2d.round_stroke),
                    kind,
                    start_x + 9.0,
                    rect.cy(),
                    17.0,
                    &ib,
                    1.95,
                );
            }
            d2d.draw_text(
                rt,
                label,
                typography::ROW_TITLE_STRONG,
                pal.on_glow_ink,
                RectF::new(start_x + 26.0, rect.y, tw + 10.0, rect.h),
                TextAlign::Left,
                true,
                false,
            );
        } else {
            d2d.draw_text(
                rt,
                label,
                typography::ROW_TITLE_STRONG,
                pal.on_glow_ink,
                rect,
                TextAlign::Center,
                true,
                false,
            );
        }
    });
    register_hit(st, rect, action);
}

fn draw_secondary_glass_button(
    st: &mut AppState,
    d2d: &D2dEngine,
    rt: &ID2D1RenderTarget,
    pal: &NativePalette,
    rect: RectF,
    label: &str,
    action: UiAction,
) {
    // DESIGN.md §4 Buttons Secondary: same 50pt capsule in glass with ink label (never amber outline!)
    let (sc, op) = action_scale_opacity(st, action);
    d2d.with_scale(rt, rect.cx(), rect.cy(), sc, || {
        d2d.draw_glass_surface(rt, pal, rect, radius::FULL, false, op);
        d2d.draw_text(
            rt,
            label,
            typography::ROW_TITLE_STRONG,
            pal.ink,
            rect,
            TextAlign::Center,
            true,
            false,
        );
    });
    register_hit(st, rect, action);
}
