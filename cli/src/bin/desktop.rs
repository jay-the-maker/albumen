// SPDX-License-Identifier: Apache-2.0

//! Windowless launcher. On Windows this binary uses the windows subsystem,
//! so opening Albumen does not show a console. `albumen` stays a console
//! program for the command line.

#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    albumen::desktop_exit()
}
