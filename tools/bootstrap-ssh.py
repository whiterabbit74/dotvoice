#!/usr/bin/env python3
"""First access to a fresh emOS Echo Dot 2: SSH over the USB serial console.

emOS has no SSH server of its own. Its USB port is a serial console with a root
shell (/dev/cu.usbmodem* on macOS, /dev/ttyACM* on Linux). This script types
into that shell and:

  1. uploads the dropbear SSH server (bin/dropbear-armv7) and checks its SHA-256,
  2. uploads tools/edge-autostart.sh (it starts dropbear and opens port 22),
  3. adds your public key to /data/local/etc/dropbear/root/.ssh/authorized_keys,
  4. starts dropbear, prints the speaker's IP and checks `ssh root@IP` from here,
  5. saves the IP to deploy/local/echo.env for the other tools.

Everything after this goes over SSH: tools/provision.sh install.
dropbear comes back after a reboot only once the watchdog is installed
(provision.sh install does that); before that, run this script again.

  python3 tools/bootstrap-ssh.py                  # finds the serial port itself
  python3 tools/bootstrap-ssh.py --port /dev/cu.usbmodem101 --key ~/.ssh/id_ed25519.pub

Tests drive a local shell instead of the Echo: --exec "sh" --root DIR.
Standard library only.
"""
import argparse
import base64
import glob
import hashlib
import os
import pty
import re
import select
import subprocess
import sys
import termios
import time
import tty

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
CHUNK = 1000  # base64 characters per line: below the 1024 tty line limit on macOS
RC_RE = re.compile(rb"__DV_RC_(\d+)__")
BEG = b"__DV_BEG__"


def die(msg):
    print(f"error: {msg}", file=sys.stderr)
    sys.exit(1)


class Console:
    """A shell on the other end of a tty: the Echo's serial console or a test pty."""

    def __init__(self, fd, proc=None):
        self.fd = fd
        self.proc = proc
        self.buf = b""

    @classmethod
    def serial(cls, path):
        try:
            fd = os.open(path, os.O_RDWR | os.O_NOCTTY)
        except OSError as e:
            die(f"cannot open {path}: {e.strerror} (is another program using it? screen, minicom)")
        tty.setraw(fd)  # no CR/LF rewriting on our side, or the Echo sees "ls\r"
        attrs = termios.tcgetattr(fd)
        attrs[4] = attrs[5] = termios.B115200
        termios.tcsetattr(fd, termios.TCSANOW, attrs)
        return cls(fd)

    @classmethod
    def local(cls, argv):
        master, slave = pty.openpty()
        proc = subprocess.Popen(argv, stdin=slave, stdout=slave, stderr=slave,
                                start_new_session=True, close_fds=True)
        os.close(slave)
        return cls(master, proc)

    def write(self, data):
        while data:
            n = os.write(self.fd, data)
            data = data[n:]

    def read_until(self, pattern, timeout):
        end = time.monotonic() + timeout
        while True:
            m = pattern.search(self.buf)
            if m:
                return m
            left = end - time.monotonic()
            if left <= 0:
                return None
            r, _, _ = select.select([self.fd], [], [], left)
            if r:
                try:
                    chunk = os.read(self.fd, 65536)
                except OSError:
                    chunk = b""
                if not chunk:
                    return None
                self.buf += chunk

    def run(self, cmd, timeout=30):
        """Run one shell line, return (exit code, output). The markers are split
        with '' so the echoed command line never matches them."""
        self.buf = b""
        self.write(f"echo __DV_B''EG__; {cmd}; echo __DV_R''C_$?__\n".encode())
        m = self.read_until(RC_RE, timeout)
        if not m:
            die(f"no answer from the shell in {timeout} s to: {cmd[:60]}")
        out = self.buf[:m.start()]
        i = out.rfind(BEG + b"\n")
        j = out.rfind(BEG + b"\r\n")
        if j > i:
            out = out[j + len(BEG) + 2:]
        elif i >= 0:
            out = out[i + len(BEG) + 1:]
        self.buf = self.buf[m.end():]
        return int(m.group(1)), out.replace(b"\r", b"").decode("utf-8", "replace").strip()

    def must(self, cmd, what, timeout=30):
        rc, out = self.run(cmd, timeout)
        if rc != 0:
            die(f"{what} failed (exit {rc}): {out[-400:]}")
        return out

    def close(self):
        os.close(self.fd)
        if self.proc:
            self.proc.terminate()
            self.proc.wait(5)


def find_port():
    ports = sorted(glob.glob("/dev/cu.usbmodem*") + glob.glob("/dev/ttyACM*"))
    if not ports:
        die("no USB serial port found. Plug the Echo into this computer with a data USB cable "
            "(emOS must be installed). Then pass --port if it still isn't found.")
    if len(ports) > 1:
        die(f"several serial ports: {', '.join(ports)}. Pick one with --port")
    return ports[0]


def find_key():
    for name in ("id_ed25519.pub", "id_ecdsa.pub", "id_rsa.pub"):
        p = os.path.expanduser(f"~/.ssh/{name}")
        if os.path.isfile(p):
            return p
    die("no SSH key in ~/.ssh. Make one: ssh-keygen -t ed25519")


def read_key(path):
    with open(os.path.expanduser(path)) as f:
        key = f.read().strip()
    if "\n" in key or not re.match(r"^(ssh-|ecdsa-|sk-)\S+ [A-Za-z0-9+/=]+( .*)?$", key):
        die(f"{path} is not one public key line")
    if "'" in key:
        die(f"{path}: the key comment has a quote mark, remove it")
    return key


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            h.update(b)
    return h.hexdigest()


def upload(con, local, remote, mode):
    """Upload a file as base64 lines, decode on the Echo, compare SHA-256."""
    data = base64.b64encode(open(local, "rb").read()).decode()
    want = sha256(local)
    tmp = remote + ".b64"
    for attempt in (1, 2):
        con.must(f": > '{tmp}'", f"create {tmp}")
        total = len(data)
        for off in range(0, total, CHUNK):
            con.must(f"echo '{data[off:off + CHUNK]}' >> '{tmp}'", f"write {tmp}")
            if sys.stderr.isatty():
                print(f"\r  {os.path.basename(local)}: {min(off + CHUNK, total) * 100 // total}%",
                      end="", file=sys.stderr, flush=True)
        if sys.stderr.isatty():
            print(file=sys.stderr)
        got = con.must(
            f"$DV_B64 -d < '{tmp}' > '{remote}.new' && rm -f '{tmp}' && "
            f"{{ sha256sum '{remote}.new' 2>/dev/null || busybox sha256sum '{remote}.new'; }} | cut -d' ' -f1",
            f"decode {remote}")
        if got.split()[-1:] == [want]:
            con.must(f"chmod {mode} '{remote}.new' && mv '{remote}.new' '{remote}'", f"install {remote}")
            return
        print(f"  checksum mismatch for {remote} (attempt {attempt}), uploading again", file=sys.stderr)
    die(f"{remote} arrived damaged twice: try another USB cable or port")


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--port", help="serial port (default: the only /dev/cu.usbmodem* or /dev/ttyACM*)")
    ap.add_argument("--key", help="public key to allow (default: ~/.ssh/id_ed25519.pub, id_ecdsa.pub, id_rsa.pub)")
    ap.add_argument("--dropbear", default=os.path.join(ROOT, "bin", "dropbear-armv7"),
                    help="dropbear binary for the Echo (default: bin/dropbear-armv7)")
    ap.add_argument("--no-save", action="store_true", help="don't write deploy/local/echo.env")
    ap.add_argument("--exec", dest="exec_cmd", help=argparse.SUPPRESS)  # tests: local shell
    ap.add_argument("--root", default="", help=argparse.SUPPRESS)  # tests: path prefix
    a = ap.parse_args()

    if not os.path.isfile(a.dropbear):
        die(f"no {a.dropbear}: download a release (tools/fetch-release.sh) or build it "
            "(tools/build-release.sh all)")
    sums = a.dropbear + ".sha256"
    if os.path.isfile(sums) and open(sums).read().split()[0] != sha256(a.dropbear):
        die(f"{a.dropbear} does not match {sums}: download it again")
    key = read_key(a.key or find_key())

    if a.exec_cmd:
        con = Console.local(["/bin/sh", "-c", a.exec_cmd])
    else:
        port = a.port or find_port()
        print(f"Serial console: {port}")
        con = Console.serial(port)

    r = a.root
    bin_dir, etc = f"{r}/data/local/bin", f"{r}/data/local/etc"
    home = f"{etc}/dropbear/root/.ssh"
    try:
        # Wake the shell: drop any half-typed line, then switch its tty to raw
        # without echo (no line length limit, no CR/LF rewriting).
        con.write(b"\x03\x15\n")
        time.sleep(0.5)
        con.run("stty raw -echo 2>/dev/null || busybox stty raw -echo 2>/dev/null; true", 10)
        uid = con.must("id -u", "check the shell")
        if uid != "0" and not a.exec_cmd:
            die(f"the console shell is not root (uid {uid}): is emOS installed on this Echo?")
        if not a.exec_cmd:
            rc, _ = con.run("[ -f /data/local/bin/start_server.sh ]", 10)
            if rc != 0:
                die("no /data/local/bin/start_server.sh: finish the EchoMuse setup first (docs/INSTALL.md)")
        con.must("if command -v base64 >/dev/null 2>&1; then DV_B64=base64; else DV_B64='busybox base64'; fi",
                 "find base64")
        con.must(f"mkdir -p '{bin_dir}' '{home}' '{etc}/dotvoice' && chmod 700 '{etc}/dropbear/root' '{home}'",
                 "create folders")

        print("Uploading:")
        upload(con, a.dropbear, f"{bin_dir}/dropbearmulti", 755)
        print("  ok  dropbear")
        script = os.path.join(HERE, "edge-autostart.sh")
        upload(con, script, f"{bin_dir}/edge-autostart.sh.new-bootstrap", 755)
        con.must(f"sh -n '{bin_dir}/edge-autostart.sh.new-bootstrap' && "
                 f"mv '{bin_dir}/edge-autostart.sh.new-bootstrap' '{bin_dir}/edge-autostart.sh'",
                 "install edge-autostart.sh")
        print("  ok  edge-autostart.sh")
        ak = f"{home}/authorized_keys"
        con.must(f"touch '{ak}' && chmod 600 '{ak}' && "
                 f"{{ grep -qxF '{key}' '{ak}' || echo '{key}' >> '{ak}'; }}", "add the key")
        print(f"  ok  key {' '.join(key.split()[2:]) or key.split()[0]}")

        env = f"DV_ROOT='{r}' " if r else ""
        con.must(f"{env}sh '{bin_dir}/edge-autostart.sh' ssh", "start dropbear", 60)
        ip = con.run("ip -4 -o addr show 2>/dev/null | grep -v ' lo ' | "
                     "sed -n 's#.* inet \\([0-9.]*\\)/.*#\\1#p' | head -n 1", 10)[1].strip()
        con.run("stty sane 2>/dev/null || busybox stty sane 2>/dev/null; true", 5)
    finally:
        con.close()

    if not re.fullmatch(r"\d+\.\d+\.\d+\.\d+", ip or ""):
        print("dropbear is running, but the Echo has no IP yet: is Wi-Fi set up? "
              "Find it in your router, then: ssh root@IP")
        return
    print(f"Echo IP: {ip}")
    if not a.no_save:
        local = os.environ.get("DV_LOCAL") or os.path.join(ROOT, "deploy", "local")
        os.makedirs(local, exist_ok=True)
        with open(os.path.join(local, "echo.env"), "w") as f:
            f.write(f"# Written by tools/bootstrap-ssh.py. Reserve this IP in your router.\nECHO={ip}\n")
        print(f"Saved to {os.path.join(local, 'echo.env')}")
    if a.exec_cmd:
        return
    cmd = ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10",
           "-o", "StrictHostKeyChecking=accept-new", f"root@{ip}", "echo ssh-ok"]
    res = subprocess.run(cmd, capture_output=True, text=True)
    if res.stdout.strip() == "ssh-ok":
        print(f"SSH works: ssh root@{ip}\nNext: tools/provision.sh install")
    else:
        msg = res.stderr.strip().splitlines()[-1:] or ["no answer"]
        hint = (f"  ssh-keygen -R {ip}   (old host key of this address)\n"
                if "IDENTIFICATION HAS CHANGED" in res.stderr else "")
        die(f"dropbear started, but ssh root@{ip} failed: {msg[0]}\n{hint}"
            "  Is this computer on the same network as the Echo?")


if __name__ == "__main__":
    main()
