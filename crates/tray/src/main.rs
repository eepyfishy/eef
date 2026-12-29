//! eef tray: starts the installed eef coordinator and/or eef node at sign-in
//! without a console window, keeps them running and shows their state.
//!
//! The tray only starts, stops and observes the roles through the same
//! commands and local status pages a person already has. It never pairs
//! devices or grants permissions.

#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

mod args;
mod icon;
mod local_api;
mod logo;
mod logs;
mod overlay;
#[cfg(windows)]
mod overlay_win;
#[cfg(windows)]
mod platform;
#[cfg(windows)]
mod shown_win;
#[allow(dead_code)]
#[path = "../../../shared/startup_link.rs"]
mod startup_link;
mod supervise;
#[cfg(windows)]
mod video_win;
mod view;
mod wav;

#[cfg(windows)]
fn main() {
    std::process::exit(platform::run());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The eef tray is only available on Windows. Start eef or eefn directly.");
    std::process::exit(2);
}
