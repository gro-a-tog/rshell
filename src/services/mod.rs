//! Protocol adapters for compositor and local command interfaces.

pub mod backlight;
pub mod backlight_worker;
pub mod battery;
pub mod battery_worker;
pub mod command_server;
pub mod control_state;
pub mod dbus_adapter;
pub mod dbus_notification;
pub mod device_state;
pub mod hyprland;
pub mod mpris;
pub mod mpris_worker;
pub mod notification_state;
pub mod output_router;
pub mod overview_state;
pub mod session;
pub mod state_sync;
pub mod status_notifier;
pub mod tray_dock_state;
pub mod tray_worker;
pub mod volume;
pub mod volume_worker;
pub mod wallpaper;
pub mod wallpaper_runtime;
