// SPDX-License-Identifier: Apache-2.0

//! Start menu entry for the Windows MSIX package.
//!
//! The Start menu starts this program with no arguments. It starts
//! `albumen browse` from the same folder, which opens the library in the
//! browser on this computer, and waits for it. No console window opens.
//! Albumen writes its catalog, thumbnails, and remembered folder in its own
//! data folder. The photo folder is only read.

#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::Command;

fn main() {
    let Ok(exe) = std::env::current_exe() else {
        std::process::exit(1);
    };
    let Some(dir) = exe.parent() else {
        std::process::exit(1);
    };
    let albumen = dir.join(if cfg!(windows) {
        "albumen.exe"
    } else {
        "albumen"
    });
    let mut command = Command::new(albumen);
    command.arg("browse");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: the console binary runs without a console window.
        command.creation_flags(0x0800_0000);
    }
    match command.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(_) => std::process::exit(1),
    }
}
