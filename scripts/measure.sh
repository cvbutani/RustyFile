#!/usr/bin/env bash
# Measures binary size, startup time and memory of an idle server (Linux only).
#
#   scripts/measure.sh path/to/rustydrive [work-dir]
#
# Creates its own files and data under the work directory and removes them
# again. No account is created: an idle server is measured, not one under load.
set -euo pipefail

BIN=${1:?usage: measure.sh path/to/rustydrive [work-dir]}
WORK=${2:-$(mktemp -d)}

exec python3 -I - "$BIN" "$WORK" <<'PY'
import http.client, os, shutil, signal, statistics, subprocess, sys, time

binary, work = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
port = 18080
env = {k: v for k, v in os.environ.items() if not k.startswith(("RUSTYDRIVE_", "RUSTYFILE_"))}


def start(root, data):
    began = time.perf_counter()
    proc = subprocess.Popen(
        [binary, "--host", "127.0.0.1", "--port", str(port), "--root", root,
         "--data-dir", data, "--log-level", "warn"],
        env=env, cwd=work, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    while time.perf_counter() - began < 30:
        if proc.poll() is not None:
            sys.exit(f"server exited with {proc.returncode}")
        try:
            conn = http.client.HTTPConnection("127.0.0.1", port, timeout=1)
            conn.request("GET", "/api/health")
            if conn.getresponse().status == 200:
                return proc, (time.perf_counter() - began) * 1000
        except OSError:
            time.sleep(0.001)
    proc.kill()
    sys.exit("server did not answer within 30 s")


def stop(proc):
    proc.send_signal(signal.SIGTERM)
    proc.wait(timeout=30)


def cpu_ticks(pid):
    fields = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
    return int(fields[11]) + int(fields[12])


def wait_until_quiet(pid, quiet_seconds=10):
    """Returns once indexing has stopped using CPU."""
    last, since, began = cpu_ticks(pid), time.time(), time.time()
    while time.time() - since < quiet_seconds:
        time.sleep(1)
        now = cpu_ticks(pid)
        if now - last > 2:
            since = time.time()
        last = now
    return since - began


def memory_mb(pid):
    values = {}
    for line in open(f"/proc/{pid}/status"):
        name, _, rest = line.partition(":")
        if name in ("VmRSS", "VmHWM"):
            values[name] = int(rest.split()[0]) / 1024
    return values


def make_files(root, count):
    os.makedirs(root)
    for i in range(count):
        folder = os.path.join(root, f"d{i // 500:04}")
        if i % 500 == 0:
            os.makedirs(folder)
        with open(os.path.join(folder, f"note-{i:06}.txt"), "w") as f:
            f.write(f"note {i}: a small text file for the search index\n" * 4)


print(f"binary size: {os.path.getsize(binary) / 1048576:.1f} MiB")
for count in (0, 10_000, 100_000):
    base = os.path.join(work, f"run-{count}")
    root, data = os.path.join(base, "files"), os.path.join(base, "data")
    shutil.rmtree(base, ignore_errors=True)
    make_files(root, count)

    proc, first = start(root, data)
    indexing = wait_until_quiet(proc.pid)
    time.sleep(50)
    after_first = memory_mb(proc.pid)
    stop(proc)

    later = []
    for _ in range(20):
        proc, ms = start(root, data)
        later.append(ms)
        stop(proc)

    proc, _ = start(root, data)
    wait_until_quiet(proc.pid)
    time.sleep(50)
    restarted = memory_mb(proc.pid)
    stop(proc)

    print(f"files={count}: first start {first:.0f} ms, later start median "
          f"{statistics.median(later):.0f} ms (max {max(later):.0f}), "
          f"indexing {indexing:.0f} s, idle {after_first['VmRSS']:.0f} MiB after first run, "
          f"{restarted['VmRSS']:.0f} MiB after restart, peak {after_first['VmHWM']:.0f} MiB",
          flush=True)
    shutil.rmtree(base)
PY
