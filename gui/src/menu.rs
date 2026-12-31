//! macOS 螢幕頂端的選單列。沒有選單列時，全螢幕下滑鼠移到頂端不會出現任何東西。

use gpui_kit::component::input::{Copy, Cut, Paste, SelectAll};
use gpui_kit::*;

use crate::app::Quit;

actions!(kurabak, [Hide, Minimize, Zoom, ToggleFullscreen]);

/// 須在 [`crate::app::bind_quit`] 之後呼叫：選單項目的快捷鍵取自此時已綁定的按鍵。
pub fn install(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("ctrl-cmd-f", ToggleFullscreen, None),
    ]);
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &Minimize, cx| with_active_window(cx, |w| w.minimize_window()));
    cx.on_action(|_: &Zoom, cx| with_active_window(cx, |w| w.zoom_window()));
    cx.on_action(|_: &ToggleFullscreen, cx| with_active_window(cx, |w| w.toggle_fullscreen()));
    cx.set_menus([
        Menu::new("Kurabak").items([
            MenuItem::action("隱藏 Kurabak", Hide),
            MenuItem::separator(),
            MenuItem::action("結束 Kurabak", Quit),
        ]),
        Menu::new("編輯").items([
            MenuItem::os_action("剪下", Cut, OsAction::Cut),
            MenuItem::os_action("拷貝", Copy, OsAction::Copy),
            MenuItem::os_action("貼上", Paste, OsAction::Paste),
            MenuItem::os_action("全選", SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("視窗").items([
            MenuItem::action("縮到最小", Minimize),
            MenuItem::action("縮放", Zoom),
            MenuItem::action("切換全螢幕", ToggleFullscreen),
        ]),
    ]);
}

/// 動作在視窗更新途中觸發，此時不能再更新同一個視窗，所以延後執行。
fn with_active_window(cx: &mut App, f: impl FnOnce(&Window) + 'static) {
    cx.defer(move |cx| {
        if let Some(window) = cx.active_window() {
            window.update(cx, |_, window, _| f(window)).ok();
        }
    });
}

#[cfg(test)]
mod tests {
    // 不以 glob 匯入：gpui_kit 在 test-support 下含同名的 test 巨集，會遮蔽 #[test]
    use super::{ToggleFullscreen, install};
    use crate::app::bind_quit;
    use gpui_kit::prelude::*;
    use gpui_kit::{
        Context, OwnedMenuItem, TestAppContext, VisualTestContext, Window, WindowOptions, div,
    };

    /// 失敗代表選單列少了項目，或項目沒有作用：App 沒有處理該動作時，macOS 會將它顯示為停用。
    /// 編輯類由輸入框處理，沒有輸入框時本來就停用。
    #[gpui_kit::test]
    fn menu_bar_items_are_handled(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            bind_quit(cx);
            install(cx);
            let menus = cx.get_menus().unwrap();
            let names: Vec<&str> = menus.iter().map(|m| m.name.as_ref()).collect();
            assert_eq!(names, ["Kurabak", "編輯", "視窗"]);
            for menu in &menus {
                for item in &menu.items {
                    let OwnedMenuItem::Action {
                        name,
                        action,
                        os_action,
                        ..
                    } = item
                    else {
                        continue;
                    };
                    assert!(
                        os_action.is_some() || cx.is_action_available(action.as_ref()),
                        "{name}"
                    );
                }
            }
        });
    }

    struct Blank;

    impl Render for Blank {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    /// 失敗代表視窗類的選單項目按了沒反應，例如在視窗更新途中再次更新同一個視窗。
    #[gpui_kit::test]
    fn fullscreen_item_toggles_window(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(install);
        let window = cx.update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                window.activate_window();
                cx.new(|_| Blank)
            })
        });
        let (window, _) = cx.foreground_executor().block_test(window).unwrap();
        let mut cx = VisualTestContext::from_window(window, cx);
        cx.run_until_parked();
        for expected in [true, false] {
            cx.dispatch_action(ToggleFullscreen);
            cx.run_until_parked();
            assert_eq!(cx.update(|window, _| window.is_fullscreen()), expected);
        }
    }
}
