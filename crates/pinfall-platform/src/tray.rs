//! 系统托盘：显示/隐藏、窗口特效与退出。
//!
//! 托盘只负责**产生命令**，不直接操作窗口；命令由 app 转成 eframe 视口指令执行。
//! 这样平台层不依赖 egui，也不会绕过能力门禁。

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::error::{Result, TrayError};
use crate::window::WindowEffects;

/// 「显示/隐藏」菜单项 id。
pub const ID_SHOW_HIDE: &str = "pinfall.show_hide";
/// 置顶。
pub const ID_ALWAYS_ON_TOP: &str = "pinfall.always_on_top";
/// 点击穿透。
pub const ID_CLICK_THROUGH: &str = "pinfall.click_through";
/// 退出。
pub const ID_EXIT: &str = "pinfall.exit";

/// 托盘产生的命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    /// 显示并聚焦主窗。
    ShowWindow,
    /// 切换主窗显示/隐藏。
    ToggleVisibility,
    /// 切换置顶。
    ToggleAlwaysOnTop,
    /// 切换点击穿透。
    ToggleClickThrough,
    /// 退出应用。
    Exit,
}

impl TrayCommand {
    /// 把稳定菜单 id 映射成命令；未知 id 返回 `None`。
    pub fn from_id(id: &MenuId) -> Option<Self> {
        match id.0.as_str() {
            ID_SHOW_HIDE => Some(Self::ToggleVisibility),
            ID_ALWAYS_ON_TOP => Some(Self::ToggleAlwaysOnTop),
            ID_CLICK_THROUGH => Some(Self::ToggleClickThrough),
            ID_EXIT => Some(Self::Exit),
            _ => None,
        }
    }
}

/// 托盘菜单的全部文案，由 app 的 i18n 提供。
#[derive(Debug, Clone)]
pub struct TrayLabels {
    /// 托盘图标提示。
    pub tooltip: String,
    /// 显示主窗。
    pub show: String,
    /// 隐藏主窗。
    pub hide: String,
    /// 置顶。
    pub always_on_top: String,
    /// 点击穿透。
    pub click_through: String,
    /// 退出。
    pub exit: String,
}

/// 托盘事件队列与菜单句柄。
pub struct Tray {
    _icon: TrayIcon,
    show_hide: MenuItem,
    always_on_top: CheckMenuItem,
    click_through: CheckMenuItem,
    exit: MenuItem,
    events: Arc<Mutex<VecDeque<TrayCommand>>>,
    visible: Cell<bool>,
}

impl Tray {
    /// 创建托盘。
    ///
    /// `wake` 会在任何托盘事件到达时被调用（通常用于 `egui::Context::request_repaint`），
    /// 保证窗口隐藏时也能及时处理命令。
    pub fn new(
        labels: &TrayLabels,
        effects: WindowEffects,
        accent: [u8; 4],
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self> {
        let events = Arc::new(Mutex::new(VecDeque::new()));

        let show_hide = MenuItem::with_id(ID_SHOW_HIDE, &labels.hide, true, None);
        let always_on_top = CheckMenuItem::with_id(
            ID_ALWAYS_ON_TOP,
            &labels.always_on_top,
            true,
            effects.always_on_top,
            None,
        );
        let click_through = CheckMenuItem::with_id(
            ID_CLICK_THROUGH,
            &labels.click_through,
            true,
            effects.click_through,
            None,
        );
        let exit = MenuItem::with_id(ID_EXIT, &labels.exit, true, None);

        let menu = Menu::new();
        let top_sep = PredefinedMenuItem::separator();
        let bottom_sep = PredefinedMenuItem::separator();
        menu.append_items(&[
            &show_hide,
            &top_sep,
            &always_on_top,
            &click_through,
            &bottom_sep,
            &exit,
        ])
        .map_err(menu_error)?;

        let icon = Icon::from_rgba(dot_icon(accent), 32, 32)
            .map_err(|error| TrayError::Backend(error.to_string()))?;
        let tray = TrayIconBuilder::new()
            .with_tooltip(&labels.tooltip)
            .with_icon(icon)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .map_err(|error| TrayError::Backend(error.to_string()))?;

        let queue = Arc::clone(&events);
        let wake_menu = Arc::clone(&wake);
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            if let Some(command) = TrayCommand::from_id(&event.id) {
                queue
                    .lock()
                    .expect("托盘事件队列锁不可中毒")
                    .push_back(command);
            }
            wake_menu();
        })));

        let queue = Arc::clone(&events);
        let wake_icon = Arc::clone(&wake);
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            let show = matches!(
                event,
                TrayIconEvent::Click {
                    button: tray_icon::MouseButton::Left,
                    button_state: tray_icon::MouseButtonState::Up,
                    ..
                } | TrayIconEvent::DoubleClick {
                    button: tray_icon::MouseButton::Left,
                    ..
                }
            );
            if show {
                queue
                    .lock()
                    .expect("托盘事件队列锁不可中毒")
                    .push_back(TrayCommand::ShowWindow);
                wake_icon();
            }
        }));

        Ok(Self {
            _icon: tray,
            show_hide,
            always_on_top,
            click_through,
            exit,
            events,
            visible: Cell::new(true),
        })
    }

    /// 取出当前积压的命令，按到达顺序返回。
    pub fn drain(&self) -> Vec<TrayCommand> {
        let mut queue = self.events.lock().expect("托盘事件队列锁不可中毒");
        queue.drain(..).collect()
    }

    /// 语言切换后刷新全部菜单文案。
    pub fn set_labels(&self, labels: &TrayLabels) {
        self.show_hide.set_text(if self.visible.get() {
            &labels.hide
        } else {
            &labels.show
        });
        self.always_on_top.set_text(&labels.always_on_top);
        self.click_through.set_text(&labels.click_through);
        self.exit.set_text(&labels.exit);
        let _ = self._icon.set_tooltip(Some(labels.tooltip.as_str()));
    }

    /// 同步显示/隐藏文案。
    pub fn set_visible_state(&self, visible: bool, labels: &TrayLabels) {
        self.visible.set(visible);
        self.show_hide
            .set_text(if visible { &labels.hide } else { &labels.show });
    }

    /// 同步窗口特效勾选（使用裁剪后的实际生效值）。
    pub fn set_effects(&self, effects: WindowEffects) {
        self.always_on_top.set_checked(effects.always_on_top);
        self.click_through.set_checked(effects.click_through);
    }
}

fn menu_error(error: impl std::fmt::Display) -> TrayError {
    TrayError::Menu(error.to_string())
}

/// 32×32 点阵图标：透明背景 + 强调色圆点，中心一点用热度色。
fn dot_icon(accent: [u8; 4]) -> Vec<u8> {
    const SIZE: u32 = 32;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    let hot = [255u8, 138, 76, 255];
    let cells = 5u32;
    let pitch = SIZE / (cells + 1);
    let radius = 2i32;
    for row in 0..cells {
        for col in 0..cells {
            let center_x = (pitch * (col + 1)) as i32;
            let center_y = (pitch * (row + 1)) as i32;
            let color = if row == cells / 2 && col == cells / 2 {
                hot
            } else {
                accent
            };
            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    if dx * dx + dy * dy <= radius * radius {
                        let x = center_x + dx;
                        let y = center_y + dy;
                        if (0..SIZE as i32).contains(&x) && (0..SIZE as i32).contains(&y) {
                            let index = ((y as u32 * SIZE + x as u32) * 4) as usize;
                            rgba[index..index + 4].copy_from_slice(&color);
                        }
                    }
                }
            }
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_ids_are_stable() {
        assert_eq!(
            TrayCommand::from_id(&MenuId::new(ID_CLICK_THROUGH)),
            Some(TrayCommand::ToggleClickThrough)
        );
        assert_eq!(
            TrayCommand::from_id(&MenuId::new(ID_EXIT)),
            Some(TrayCommand::Exit)
        );
        // 已移除的尺寸与透明菜单不再映射任何命令。
        assert_eq!(
            TrayCommand::from_id(&MenuId::new("pinfall.size.small")),
            None
        );
        assert_eq!(
            TrayCommand::from_id(&MenuId::new("pinfall.transparent")),
            None
        );
    }

    #[test]
    fn icon_has_four_bytes_per_pixel() {
        let rgba = dot_icon([43, 217, 166, 255]);
        assert_eq!(rgba.len(), 32 * 32 * 4);
        assert!(rgba.iter().any(|byte| *byte != 0));
    }
}
