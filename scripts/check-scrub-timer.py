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
        systemctl.write_text("#!/bin/sh\nif [ \"$2\" = albumen-scrub.timer ]; then\n  case \"$1\" in\n    enable)\n      if [ -f \"$TIMER_STATE.fail\" ]; then\n        n=$(cat \"$TIMER_STATE.fail\")\n        if [ \"$n\" -gt 0 ]; then echo $((n - 1)) > \"$TIMER_STATE.fail\"; exit 1; fi\n      fi\n      echo enabled > \"$TIMER_STATE\" ;;\n    disable) echo disabled > \"$TIMER_STATE\" ;;\n    is-enabled) cat \"$TIMER_STATE\" ;;\n  esac\nfi\nexit 0\n")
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
                "/etc/systemd/system": base / "etc-systemd",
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
        failures = Path(str(state) + ".fail")

        def run_failing():
            failures.write_text("3")
            result = subprocess.run(
                ["sh", str(base / "postinst"), "configure", "0.1.0"],
                env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            )
            if result.returncode == 0 or "could not enable albumen-scrub.timer" not in result.stderr:
                raise SystemExit("FAIL: persistent enable failure was not reported")

        failures.write_text("1")
        run("postinst", "configure", "0.1.0")
        expect("enabled", "transient enable failure retried during configure")
        state.write_text("disabled")
        run("postinst", "configure", "0.1.0")
        expect("disabled", "upgrade keeps administrator choice after transient failure")

        state.write_text("disabled")
        (data / ".scrub-timer-initialized").unlink()
        run_failing()
        expect("disabled", "failed first enable reports an error")
        run("postinst", "configure", "0.1.0")
        expect("enabled", "unfinished configuration retries enabling")
        run("prerm", "deconfigure")
        run_failing()
        expect("disabled", "failed enable after deconfigure reports an error")
        run("postinst", "configure", "0.1.0")
        expect("enabled", "later configure retries after deconfigure")

        (data / ".scrub-timer-initialized").unlink()
        state.write_text("masked")
        run("postinst", "configure", "0.1.0")
        expect("masked", "masked timer stays masked")


        (data / ".scrub-timer-initialized").unlink()
        state.write_text("masked-runtime")
        run("postinst", "configure", "0.1.0")
        expect("masked-runtime", "runtime mask is preserved")
        link = base / "etc-systemd" / "timers.target.wants" / "albumen-scrub.timer"
        if not link.is_symlink() or str(link.readlink()) != "/usr/lib/systemd/system/albumen-scrub.timer":
            raise SystemExit("FAIL: runtime mask did not preserve persistent timer enablement")
        if (data / ".scrub-timer-resume").exists():
            raise SystemExit("FAIL: runtime mask left a deferred enable")
        print("ok: runtime mask records persistent enablement for the next boot")


        run("prerm", "deconfigure")
        if not (data / ".scrub-timer-resume").exists():
            raise SystemExit("FAIL: deconfigure lost enablement under a runtime mask")
        run("postinst", "configure", "0.1.0")
        expect("enabled", "configure after deconfigure under a runtime mask")


if __name__ == "__main__":
    main()
