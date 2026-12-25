// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::Path;

/// Detecta sesión Wayland + GPU NVIDIA propietaria antes de inicializar GTK/WebKitGTK
/// y aplica `WEBKIT_DISABLE_DMABUF_RENDERER=1` como fallback seguro contra ventanas en blanco.
fn configure_linux_graphics_fallbacks() {
    let is_wayland = std::env::var("XDG_SESSION_TYPE")
        .map(|v| v.eq_ignore_ascii_case("wayland"))
        .unwrap_or(false)
        || std::env::var("WAYLAND_DISPLAY").is_ok();

    let has_nvidia = Path::new("/proc/driver/nvidia/version").exists();

    if is_wayland
        && has_nvidia
        && std::env::var("WEBKIT_DISABLE_DMABUF_RENDERER").is_err()
    {
        // Seguro: se ejecuta antes de crear hilos secundarios o inicializar GTK/WebKit
        unsafe {
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
    }
}

fn main() {
    configure_linux_graphics_fallbacks();
    gnusync_lib::run();
}
