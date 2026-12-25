// SPDX-License-Identifier: Apache-2.0

use std::process::Command;

#[test]
fn version_flag_prints_without_a_library() {
    let output = Command::new(env!("CARGO_BIN_EXE_albumen"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("albumen"), "{text}");
    assert!(text.contains(env!("CARGO_PKG_VERSION")), "{text}");
    assert!(!text.contains("albumen-mcp"), "{text}");
    assert!(!text.contains("albumen-receive"), "{text}");
}
