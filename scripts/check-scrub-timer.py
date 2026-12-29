# SPDX-License-Identifier: Apache-2.0
"""Exercise the Debian maintainer scripts in a temporary folder with stubbed
system commands. Nothing on the host is installed or changed."""
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]


def main():
    with tempfile.TemporaryDirectory(prefix="albumen-scrub-package-") as tmp:
        base = Path(tmp)
        data = base / "data"
        data.mkdir()
        systemd = base / "systemd"
        systemd.mkdir()
        binary = base / "bin"
        binary.mkdir()
        state = base / "timer-state"
        state.write_text("disabled")
        systemctl = binary / "systemctl"
        systemctl.write_text(
            "#!/bin/sh\n"
            'if [ "$2" = albumen-scrub.timer ]; then\n'
            '  case "$1" in\n'
            '    enable) if [ -n "${FAIL_TIMER_ENABLE:-}" ]; then exit 1; fi; echo enabled > "$TIMER_STATE" ;;\n'
            '    disable) echo disabled > "$TIMER_STATE" ;;\n'
            '    is-enabled) cat "$TIMER_STATE" ;;\n'
            "  esac\n"
            "fi\n"
            "exit 0\n"
        )
        systemctl.chmod(0o755)
        for name in ["getent", "addgroup", "adduser", "chown"]:
            p = binary / name
            p.write_text("#!/bin/sh\nexit 0\n")
            p.chmod(0o755)
        for name in ["postinst", "prerm"]:
            text = (ROOT / "packaging" / "debian" / name).read_text()
            for old, new in {
                "/var/lib/albumen": data,
                "/run/systemd/system": systemd,
                "/srv/albumen": base / "srv",
                "/etc/albumen": base / "etc",
            }.items():
                text = text.replace(old, str(new))
            (base / name).write_text(text)
        env = dict(os.environ)
        env["PATH"] = str(binary) + os.pathsep + env.get("PATH", "")
        env["TIMER_STATE"] = str(state)

        def run(name, *args):
            subprocess.run(["sh", str(base / name), *args], env=env, check=True,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE)

        def expect(want, label):
            got = state.read_text().strip()
            if got != want:
                raise SystemExit(f"FAIL: {label}: timer is {got}, expected {want}")
            print(f"ok: {label}: timer {got}")

        run("postinst", "configure", "0.0.9")
        expect("enabled", "upgrade from a package without the timer")
        run("postinst", "configure", "0.1.0")
        expect("enabled", "later upgrade")
        run("prerm", "deconfigure")
        expect("disabled", "temporary deconfigure")
        run("postinst", "configure", "0.1.0")
        expect("enabled", "configure after deconfigure")
        state.write_text("disabled")
        run("postinst", "configure", "0.1.0")
        expect("disabled", "upgrade keeps administrator choice")
        run("prerm", "deconfigure")
        run("postinst", "configure", "0.1.0")
        expect("disabled", "deconfigure keeps administrator choice")
        run("prerm", "remove")
        run("postinst", "configure", "0.1.0")
        expect("enabled", "reinstall after removal")
        state.write_text("disabled")
        (data / ".scrub-timer-initialized").unlink()
        run("postinst", "configure")
        expect("enabled", "fresh install")


        state.write_text("disabled")
        (data / ".scrub-timer-initialized").unlink()
        env["FAIL_TIMER_ENABLE"] = "1"
        run("postinst", "configure", "0.1.0")
        expect("disabled", "failed first enable")
        del env["FAIL_TIMER_ENABLE"]
        run("postinst", "configure", "0.1.0")
        expect("enabled", "upgrade retries a failed first enable")
        run("prerm", "deconfigure")
        env["FAIL_TIMER_ENABLE"] = "1"
        run("postinst", "configure", "0.1.0")
        expect("disabled", "failed enable after deconfigure")
        del env["FAIL_TIMER_ENABLE"]
        run("postinst", "configure", "0.1.0")
        expect("enabled", "later configure retries after deconfigure")

if __name__ == "__main__":
    main()
