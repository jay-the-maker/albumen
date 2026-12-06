// SPDX-License-Identifier: Apache-2.0

fn main() -> std::process::ExitCode {
    if std::env::args_os().len() <= 1 {
        return albumen::desktop_exit();
    }
    albumen::main_exit()
}
