//! App 層級的狀態：關掉視窗後程式繼續執行（設計 §3.1），所以操作狀態不屬於視窗，
//! 主視窗可以關掉再重新開啟。

use std::time::Duration;

use gpui_kit::*;
use kurabak_core::history;
use kurabak_core::paths::Layout;
use kurabak_core::tools::{self, ToolPaths};
use smol::channel::{Receiver, Sender};

use crate::Shell;
use crate::applog;
use crate::autostart;
use crate::instance::Primary;
use crate::notify::{self, Target};
use crate::settings::{self, OverviewLayout, Settings, Telegram, WindowSize};
use crate::theme;
use crate::tray::{self, Tray};
use crate::ui::Screen;
use crate::ui::ops::OpsEvent;
use crate::ui::ops::OpsState;
use crate::ui::rustic_check::RusticCheck;
use crate::ui::scheduler::Scheduler;
use crate::ui::updater::Updater;

pub struct AppState {
    pub layout: Option<Layout>,
    /// `layout` 為 None 時的原因，主視窗開啟時顯示。
    pub layout_error: Option<String>,
    pub ops: Entity<OpsState>,
    /// 只有 Primary 實體有排程器；找不到資料目錄時是不排程的原因。
    pub scheduler: Result<Entity<Scheduler>, String>,
    /// 持有它才能保住 `gui.lock`；找不到資料目錄時為 None。
    _primary: Option<Primary>,
    _tray: Option<Tray>,
    /// 建立工作列圖示失敗的原因，顯示在總覽頂端。
    pub tray_error: Option<String>,
    /// 讀取 `settings.toml` 失敗時為預設值。此時 `settings_error` 有值，不得寫回檔案，
    /// 否則會蓋掉使用者還讀得到的內容。
    pub settings: Settings,
    /// 讀取 `settings.toml` 失敗的原因，設定畫面與總覽顯示。
    pub settings_error: Option<String>,
    /// 啟動時寫入登入時啟動的登錄失敗的原因，設定畫面顯示。
    pub autostart_error: Option<String>,
    pub updater: Entity<Updater>,
    pub rustic: Entity<RusticCheck>,
    main: Option<MainWindow>,
    /// 主視窗正在開啟時有值；開啟成功或失敗後 channel 關閉，等候的一方再讀 `main`。
    opening: Option<Receiver<()>>,
    quit_asking: bool,
}

impl Global for AppState {}

actions!(kurabak, [Quit]);

/// macOS 的 Cmd+Q 走 [`request_quit`]，有作業時先確認（設計 §3.1）。
pub fn bind_quit(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
    cx.on_action(|_: &Quit, cx| request_quit(cx));
}

#[derive(Clone)]
struct MainWindow {
    handle: AnyWindowHandle,
    shell: WeakEntity<Shell>,
}

impl AppState {
    /// `primary` 為 Err 時是沒有成為 Primary 實體的原因，此時不建立排程器。
    pub fn new(
        layout: anyhow::Result<Layout>,
        primary: Result<Primary, String>,
        cx: &mut App,
    ) -> Self {
        let (layout, layout_error) = match layout {
            Ok(l) => (Some(l), None),
            Err(e) => (None, Some(format!("{e:#}"))),
        };
        let (settings, settings_error) = match layout.as_ref().map(|l| settings::load(l.root())) {
            Some(Ok(s)) => (s, None),
            Some(Err(e)) => {
                let msg = format!("{e:#}");
                applog::line(&format!("設定檔無法讀取：{msg}"));
                (Settings::default(), Some(msg))
            }
            None => (Settings::default(), None),
        };
        tools::configure(settings.tools.clone());
        let ops = cx.new(|_| OpsState::new(layout.clone()));
        let scheduler = match &primary {
            Ok(_) => Ok(cx.new(|cx| Scheduler::new(layout.clone(), ops.clone(), cx))),
            Err(e) => Err(e.clone()),
        };
        // 每次啟動都重寫，exe 搬動後登錄的路徑才會更新。讀不到設定時不知道使用者要不要啟用，不動登錄。
        let autostart_error = if primary.is_ok() && layout.is_some() && settings_error.is_none() {
            autostart::apply(settings.autostart).err().map(|e| {
                let msg = format!("{e:#}");
                applog::line(&format!("登入時啟動：套用失敗：{msg}"));
                msg
            })
        } else {
            None
        };
        let updater = cx.new(Updater::new);
        let rustic = cx.new(RusticCheck::new);
        Self {
            layout,
            layout_error,
            ops,
            scheduler,
            _primary: primary.ok(),
            _tray: None,
            tray_error: None,
            settings,
            settings_error,
            autostart_error,
            updater,
            rustic,
            main: None,
            opening: None,
            quit_asking: false,
        }
    }
}

/// 設定畫面切換「登入時啟動」：先寫登錄，再存檔；存檔失敗時把登錄還原，
/// 讓登錄與檔案一致。失敗原因（已寫入 `gui.log`）回傳給畫面顯示，設定維持原狀。
pub fn set_autostart(enabled: bool, cx: &mut App) -> Result<(), String> {
    let state = cx.global::<AppState>();
    if state.settings_error.is_some() {
        return Err("設定檔無法讀取".to_string());
    }
    let Some(root) = state.layout.as_ref().map(|l| l.root().to_path_buf()) else {
        return Err("找不到資料目錄，無法儲存設定".to_string());
    };
    let old = state.settings.clone();
    let new = Settings {
        autostart: enabled,
        ..old.clone()
    };
    if let Err(e) = autostart::apply(enabled) {
        let msg = format!("無法設定登入時啟動：{e:#}");
        applog::line(&msg);
        return Err(msg);
    }
    if let Err(e) = settings::save(&root, &new) {
        let mut msg = format!("無法儲存設定：{e:#}");
        if let Err(e2) = autostart::apply(old.autostart) {
            msg.push_str(&format!("；登入時啟動也無法還原：{e2:#}"));
        }
        applog::line(&msg);
        return Err(msg);
    }
    let state = cx.global_mut::<AppState>();
    state.settings = new;
    state.autostart_error = None;
    applog::line(&format!(
        "登入時啟動：{}",
        if enabled { "開啟" } else { "關閉" }
    ));
    Ok(())
}

/// 設定畫面切換深色主題：立即套用；存檔失敗（或設定檔讀不到而不寫回）時本次執行仍有效，
/// 原因回傳給畫面顯示。
pub fn set_dark_mode(dark: bool, cx: &mut App) -> Result<(), String> {
    theme::apply(dark, cx);
    cx.global_mut::<AppState>().settings.dark_mode = dark;
    save_choice(cx)
}

/// 總覽切換清單或卡片；存檔失敗時的行為同 [`set_dark_mode`]。
pub fn set_overview_layout(layout: OverviewLayout, cx: &mut App) -> Result<(), String> {
    cx.global_mut::<AppState>().settings.overview_layout = layout;
    save_choice(cx)
}

fn save_choice(cx: &App) -> Result<(), String> {
    let state = cx.global::<AppState>();
    if state.settings_error.is_some() {
        return Err("設定檔無法讀取，本次選擇將不會保存".to_string());
    }
    let Some(root) = state.layout.as_ref().map(|l| l.root().to_path_buf()) else {
        return Err("找不到資料目錄，本次選擇將不會保存".to_string());
    };
    settings::save(&root, &state.settings).map_err(|e| {
        let msg = format!("無法儲存設定：{e:#}");
        applog::line(&msg);
        msg
    })
}

/// 設定畫面儲存 Telegram 設定：立即生效；存檔失敗（或設定檔讀不到而不寫回）時本次執行仍有效，
/// 原因回傳給畫面顯示。
pub fn set_telegram(telegram: Telegram, cx: &mut App) -> Result<(), String> {
    let state = cx.global_mut::<AppState>();
    state.settings.telegram = telegram;
    if state.settings_error.is_some() {
        return Err("設定檔無法讀取，本次設定將不會保存".to_string());
    }
    let Some(root) = state.layout.as_ref().map(|l| l.root().to_path_buf()) else {
        return Err("找不到資料目錄，本次設定將不會保存".to_string());
    };
    settings::save(&root, &state.settings).map_err(|e| {
        let msg = format!("無法儲存設定：{e:#}");
        applog::line(&msg);
        msg
    })
}

/// 設定頁儲存 rustic、rclone 執行檔位置：有指定的先驗證，通過才存檔並套用到 core，
/// 之後重新偵測 rustic。驗證或存檔失敗時不套用，原因回傳給畫面顯示。
pub fn set_tool_paths(paths: ToolPaths, cx: &mut App) -> Result<(), String> {
    if let Some(p) = &paths.rustic {
        tools::check_rustic_path(p).map_err(|e| format!("rustic 執行檔：{e:#}"))?;
    }
    if let Some(p) = &paths.rclone {
        tools::check_rclone_path(p).map_err(|e| format!("rclone 執行檔：{e:#}"))?;
    }
    let state = cx.global_mut::<AppState>();
    if state.settings_error.is_some() {
        return Err("設定檔無法讀取，本次設定將不會保存".to_string());
    }
    let Some(root) = state.layout.as_ref().map(|l| l.root().to_path_buf()) else {
        return Err("找不到資料目錄，本次設定將不會保存".to_string());
    };
    let mut new = state.settings.clone();
    new.tools = paths;
    settings::save(&root, &new).map_err(|e| {
        let msg = format!("無法儲存設定：{e:#}");
        applog::line(&msg);
        msg
    })?;
    tools::configure(new.tools.clone());
    state.settings = new;
    let rustic = state.rustic.clone();
    rustic.update(cx, |r, cx| r.refresh(cx));
    Ok(())
}

/// 建立工作列圖示並保存在 [`AppState`]。失敗時關閉視窗後就無法再叫出視窗，
/// 所以除了寫 `gui.log`，也在總覽頂端顯示。
pub fn install_tray(cx: &mut App) {
    match tray::install(cx) {
        Ok(t) => cx.global_mut::<AppState>()._tray = Some(t),
        Err(e) => {
            let msg = format!("{e:#}");
            applog::line(&format!("無法建立工作列圖示：{msg}"));
            cx.global_mut::<AppState>().tray_error = Some(msg);
        }
    }
}

/// 本程式執行的備份、維護失敗時發通知（設計 §3.3）。訂閱放在 App 層級，沒有開視窗時也會通知。
/// 通知的點擊回呼可能在別的執行緒上執行，經 channel 回到 gpui 再開視窗。
pub fn install_notifications(cx: &mut App) {
    let (tx, rx) = smol::channel::unbounded::<Target>();
    notify::install(tx.clone(), cx);
    let ops = cx.global::<AppState>().ops.clone();
    cx.subscribe(&ops, move |_, ev: &OpsEvent, cx| {
        notify_failure(ev, &tx, cx)
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Ok(target) = rx.recv().await {
            applog::line("點擊通知：開啟主視窗");
            cx.update(|cx| match target.screen() {
                Some(screen) => open_screen(screen, cx),
                None => show_main_window(cx),
            });
        }
    })
    .detach();
}

fn notify_failure(ev: &OpsEvent, tx: &Sender<Target>, cx: &mut App) {
    let OpsEvent::Finished {
        job,
        kind,
        result,
        started,
        aborted,
    } = ev;
    // 使用者中止的作業（「中止」或「中止並結束」）會以 Err 結束；不為它發通知。
    if *aborted || kurabak_core::process::is_closed() {
        return;
    }
    let (Err(err), Some(task_kind)) = (result, notify::notified_kind(*kind)) else {
        return;
    };
    let records = match &cx.global::<AppState>().layout {
        Some(layout) => history::load(&layout.job(job))
            .map(|h| h.records)
            .unwrap_or_else(|e| {
                applog::line(&format!(
                    "{job}：通知：歷程讀取失敗，點擊通知只開啟總覽：{e:#}"
                ));
                vec![]
            }),
        None => vec![],
    };
    let rec = notify::failed_task(&records, task_kind, *started);
    let (title, body) = notify::failure_toast(job, *kind, rec, err);
    let target = match rec {
        Some(r) => Target::Task {
            job: job.clone(),
            task: r.id.clone(),
        },
        None => Target::Overview,
    };
    let shown = notify::show(&title, &body, Some((target, tx.clone())), cx);
    let text = format!("{title}：{body}");
    cx.spawn(async move |_| {
        if let Err(e) = shown.await {
            applog::line(&format!("無法顯示通知「{text}」：{e:#}"));
        }
    })
    .detach();
    let telegram = &cx.global::<AppState>().settings.telegram;
    if telegram.enabled() {
        notify::telegram::spawn(telegram.clone(), notify::telegram::message(&title, &body));
    }
}

/// 開啟主視窗並切換到 `screen`。還原進行中時不切換，切換會丟掉還原畫面。
fn open_screen(screen: Screen, cx: &mut App) {
    let opened = main_window(cx);
    cx.spawn(async move |cx| {
        if let Some(main) = opened.await {
            cx.update(|cx| go_in_main(main, screen, cx));
        }
    })
    .detach();
}

fn go_in_main(main: MainWindow, screen: Screen, cx: &mut App) {
    let Some(shell) = main.shell.upgrade() else {
        applog::line("點擊通知：主視窗已關閉，不切換畫面");
        return;
    };
    if shell.read(cx).restoring(cx) {
        applog::line("點擊通知：還原進行中，不切換畫面");
        return;
    }
    let res = main.handle.update(cx, |_, window, cx| {
        shell.update(cx, |s, cx| s.go(screen, window, cx));
    });
    if let Err(e) = res {
        applog::line(&format!("點擊通知：無法切換畫面：{e:#}"));
    }
}

/// 第一次關閉主視窗時提示程式仍在背景執行（設計 §3.1），之後不再提示。
/// 設定檔讀不到時仍提示，但不寫回，以免蓋掉使用者的設定檔；本次執行期間不再提示。
/// 通知失敗時不記為已提示，下次關閉再試。
pub fn close_hint(cx: &mut App) {
    if cx.global::<AppState>().settings.close_hint_shown {
        return;
    }
    let shown = notify::show(
        notify::CLOSE_HINT_TITLE,
        &notify::close_hint_body(),
        None,
        cx,
    );
    cx.spawn(async move |cx| match shown.await {
        Ok(()) => cx.update(record_close_hint),
        Err(e) => applog::line(&format!("無法顯示關閉視窗的提示：{e:#}")),
    })
    .detach();
}

fn record_close_hint(cx: &mut App) {
    let state = cx.global_mut::<AppState>();
    state.settings.close_hint_shown = true;
    if state.settings_error.is_some() {
        applog::line("設定檔無法讀取，不記錄已提示關閉視窗");
        return;
    }
    let Some(root) = state.layout.as_ref().map(|l| l.root().to_path_buf()) else {
        return;
    };
    if let Err(e) = settings::save(&root, &state.settings) {
        applog::line(&format!("無法儲存設定：{e:#}"));
    }
}

/// 以上次記錄的大小在主螢幕置中；尚未記錄時為 1360×880。
fn main_window_bounds(saved: Option<WindowSize>, cx: &App) -> WindowBounds {
    let (w, h, maximized) =
        saved.map_or((1360., 880., false), |s| (s.width, s.height, s.maximized));
    let mut bounds = Bounds::centered(None, size(px(w), px(h)), cx);
    bounds.origin = bounds.origin.map(|v| v.floor());
    if maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    }
}

/// 要記錄的主視窗內容區大小；全螢幕時為 `None`，保留上次的視窗大小。
///
/// 開窗時給的大小是內容區，所以視窗模式取 `viewport_size()`。最大化只有 Windows 會回報，
/// 其還原大小為內容區（gpui_platform_windows 0.3.0 `calculate_window_bounds()`）。
pub fn window_size_to_save(window: &Window) -> Option<WindowSize> {
    let (size, maximized) = match window.window_bounds() {
        WindowBounds::Windowed(_) => (window.viewport_size(), false),
        WindowBounds::Maximized(restore) => (restore.size, true),
        WindowBounds::Fullscreen(_) => return None,
    };
    Some(WindowSize {
        width: size.width.as_f32(),
        height: size.height.as_f32(),
        maximized,
    })
}

/// 記錄主視窗大小，下次開啟沿用。
pub fn save_window_size(new: WindowSize, cx: &mut App) {
    let state = cx.global_mut::<AppState>();
    if state.settings.window == Some(new) {
        return;
    }
    state.settings.window = Some(new);
    if state.settings_error.is_some() {
        return;
    }
    let Some(root) = state.layout.as_ref().map(|l| l.root().to_path_buf()) else {
        return;
    };
    if let Err(e) = settings::save(&root, &state.settings) {
        applog::line(&format!("無法儲存視窗大小：{e:#}"));
    }
}

/// macOS 的 Dock 圖示只在有視窗時出現，沒有視窗時由選單列圖示操作；其他平台沒有作用。
/// 開啟視窗時由 [`show_main_window`] 恢復。
pub fn hide_dock_icon_without_window(cx: &mut App) {
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.set_activation_policy(ActivationPolicy::Accessory);
        }
    })
    .detach();
}

/// 有主視窗就叫到最上層，否則開一個新的。
pub fn show_main_window(cx: &mut App) {
    main_window(cx).detach();
}

/// 同 [`show_main_window`]，結果為該視窗，無法開啟時為 None。
fn main_window(cx: &mut App) -> Task<Option<MainWindow>> {
    if !cx.has_global::<AppState>() {
        return Task::ready(None);
    }
    let opened = match cx.global::<AppState>().opening.clone() {
        Some(opened) => opened,
        None => {
            if let Some(main) = cx.global::<AppState>().main.clone()
                && main
                    .handle
                    .update(cx, |_, window, _| window.activate_window())
                    .is_ok()
            {
                cx.activate(true);
                return Task::ready(Some(main));
            }
            open_main_window(cx)
        }
    };
    cx.spawn(async move |cx| {
        opened.recv().await.ok();
        cx.update(|cx| cx.global::<AppState>().main.clone())
    })
}

/// 開始開啟主視窗並記在 [`AppState`]；回傳的 channel 在開啟成功或失敗後關閉。
fn open_main_window(cx: &mut App) -> Receiver<()> {
    let saved = cx.global::<AppState>().settings.window;
    // 必須先於 activate，否則 macOS 的選單列可能不出現（gpui 的 set_activation_policy 文件）。
    cx.set_activation_policy(ActivationPolicy::Regular);
    let options = WindowOptions {
        window_bounds: Some(main_window_bounds(saved, cx)),
        titlebar: Some(TitlebarOptions {
            title: Some("Kurabak".into()),
            appears_transparent: true,
            // 按鈕高約 14px，在標題列中垂直置中
            traffic_light_position: Some(point(px(16.), px(23.))),
        }),
        // 標題列自行處理拖曳與雙擊；系統同時處理會重複縮放（gpui-component 1.1.0
        // `src/title_bar.rs` 的 `window_options`）
        app_owns_titlebar_drag: true,
        ..Default::default()
    };
    let window = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| Shell::new(window, cx))
    });
    let (done, opened) = smol::channel::bounded(1);
    cx.global_mut::<AppState>().opening = Some(opened.clone());
    cx.spawn(async move |cx| {
        let window = window.await;
        cx.update(|cx| {
            let state = cx.global_mut::<AppState>();
            state.opening = None;
            match window {
                Ok((handle, shell)) => {
                    state.main = Some(MainWindow {
                        handle,
                        shell: shell.downgrade(),
                    });
                    cx.activate(true);
                    // 尚未回答時送出的通知不會顯示，所以早於任何失敗就請求。
                    #[cfg(target_os = "macos")]
                    notify::permission::request_once();
                }
                Err(e) => {
                    state.main = None;
                    applog::line(&format!("無法開啟主視窗：{e:#}"));
                    cx.set_activation_policy(ActivationPolicy::Accessory);
                }
            }
        });
        drop(done);
    })
    .detach();
    opened
}

/// 被中止的操作要寫進 status.toml（lib 在子行程結束後記錄），所以中止後先等它們收尾再結束程式。
pub(crate) const ABORT_WAIT: Duration = Duration::from_secs(5);

/// 還原的 dry-run 與 restore 也會啟動 rustic；Windows 上父行程結束時子行程不會跟著結束，
/// 沒確認就結束會留下繼續寫檔的 rustic（設計 §5.4）。
pub fn quit_needs_confirm(ops_running: bool, restoring: bool) -> bool {
    ops_running || restoring
}

/// 開啟（或叫到最上層）主視窗並在其上詢問；結果為是否選了第一個按鈕。
/// 主視窗無法開啟時回傳 None。視窗可能在詢問前被使用者關掉，所以每次都取當下的視窗。
pub(crate) fn confirm_in_main(
    message: String,
    answers: &'static [&'static str],
    cx: &mut App,
) -> Task<Option<bool>> {
    let opened = main_window(cx);
    cx.spawn(async move |cx| {
        let answer = opened
            .await?
            .handle
            .update(cx, |_, window, cx| {
                window.prompt(PromptLevel::Warning, &message, None, answers, cx)
            })
            .inspect_err(|e| applog::line(&format!("無法在主視窗詢問：{e:#}")))
            .ok()?;
        Some(answer.await == Ok(0))
    })
}

/// 主視窗的還原畫面正在 dry-run 或還原。
pub(crate) fn restoring(cx: &App) -> bool {
    cx.global::<AppState>()
        .main
        .as_ref()
        .and_then(|m| m.shell.upgrade())
        .is_some_and(|s| s.read(cx).restoring(cx))
}

/// 結束程式或更新前要先確認、確認後要等它們收尾。
pub(crate) fn busy(cx: &App) -> bool {
    let ops_running = cx.global::<AppState>().ops.read(cx).any_running();
    quit_needs_confirm(ops_running, restoring(cx))
}

/// 結束程式。有作業或還原進行中時先在主視窗確認；確認後中止所有 rustic 子行程，
/// 等它們收尾（最多 [`ABORT_WAIT`]）再結束。
pub fn request_quit(cx: &mut App) {
    if !busy(cx) {
        applog::line("結束程式");
        // 不算「執行中」的查詢（快照清單、ls）也可能還有 rustic 在跑，Windows 上父行程
        // 結束時它不會跟著結束。kill_all 不可復原，所以只在確定結束時呼叫。
        kurabak_core::process::kill_all();
        cx.quit();
        return;
    }
    if cx.global::<AppState>().quit_asking {
        show_main_window(cx);
        return;
    }
    cx.global_mut::<AppState>().quit_asking = true;
    applog::line("結束程式：有作業正在執行，詢問是否中止");
    let answer = confirm_in_main(
        "有任務正在執行，結束程式將中止執行。".into(),
        &["中止並結束", "取消"],
        cx,
    );
    cx.spawn(async move |cx| {
        let answer = answer.await;
        if answer != Some(true) {
            applog::line(match answer {
                Some(_) => "使用者取消結束",
                None => "結束程式：無法在主視窗詢問，不結束",
            });
            cx.update(|cx| cx.global_mut::<AppState>().quit_asking = false);
            return;
        }
        applog::line("使用者確認結束：中止所有 rustic 子行程");
        kurabak_core::process::kill_all();
        let step = Duration::from_millis(100);
        let mut waited = Duration::ZERO;
        while waited < ABORT_WAIT && cx.update(|cx| busy(cx)) {
            cx.background_executor().timer(step).await;
            waited += step;
        }
        if waited >= ABORT_WAIT {
            applog::line("等候被中止的操作收尾逾時，直接結束");
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

#[cfg(test)]
mod tests {
    // 不以 glob 匯入：gpui_kit 在 test-support 下含同名的 test 巨集，會遮蔽 #[test]
    use super::main_window_bounds;
    use crate::settings::WindowSize;
    use gpui_kit::TestAppContext;

    /// 失敗代表視窗的起點落在半個像素上：macOS 會把外框對齊到整數而多出 1px，
    /// 移動視窗後存下這個大小，之後每次重開都再長高 1px。
    #[gpui_kit::test]
    fn window_origin_is_whole_pixels(cx: &mut TestAppContext) {
        for height in [700., 701.] {
            let saved = WindowSize {
                width: height + 300.,
                height,
                maximized: false,
            };
            let bounds = cx
                .update(|cx| main_window_bounds(Some(saved), cx))
                .get_bounds();
            for v in [bounds.origin.x, bounds.origin.y] {
                assert_eq!(v.as_f32().fract(), 0., "{bounds:?}");
            }
            assert_eq!(bounds.size.height.as_f32(), height);
        }
    }
}
