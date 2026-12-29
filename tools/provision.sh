#!/bin/sh
# Install dotvoice on an Echo Dot 2 running emOS (docs/INSTALL.md).
#
#   tools/provision.sh up          start the EchoMuse controller in Docker (installs emOS, once)
#   tools/provision.sh down        stop it (its data stays in ./echomuse-provision)
#   (then: python3 tools/bootstrap-ssh.py — SSH over the USB cable)
#   tools/provision.sh init [ENGINE]  create deploy/local/dotvoice.toml and dotvoice.env (600);
#                                  ENGINE: chatgpt (default), chatgpt_dot, gemini_live,
#                                  openai_realtime, pipeline, grok_bot
#   tools/provision.sh check       check the Echo: SSH, emOS, space, memory, wake word models
#   tools/provision.sh install     checks, upload everything, switch to dotvoice, verify
#   tools/provision.sh verify      is dotvoice running on the Echo (process, ports, log)
#   tools/provision.sh logs        last 60 lines of the dotvoice log
#   tools/provision.sh page        print the speaker's page link (with its token) and Keys password
#   tools/provision.sh rollback    switch off: the Echo goes back to the EchoMuse controller
#
# The Echo address comes from deploy/local/echo.env (bootstrap-ssh.py writes it),
# or ECHO=<IP>, or a second argument: tools/provision.sh check 192.168.1.50.
# Uploaded: bin/dotvoice-armv7 (tools/fetch-release.sh), bin/shairport-sync-armv7 and
# bin/dropbear-armv7 if present, deploy/local/{dotvoice.toml,dotvoice.env,codex-auth.json,grok-auth.json},
# deploy/local/wake/*.onnx (your own wake word models).
# dotvoice.env, codex-auth.json and grok-auth.json change on the speaker (keys page, session refresh):
# a later install keeps the speaker's copy if it changed there; DV_FORCE_PUSH=1 replaces it.
# Overrides: DV_BIN, DV_CONFIG, DV_ENV, SPS_BIN, DROPBEAR_BIN, DIR, SERVER_IP, HOME_CONTROLLER.
# Each check prints ok or ERROR with a hint; install stops at the first failed group.
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
. "$ROOT/tools/lib.sh"
DIR="${DIR:-$PWD/echomuse-provision}"
# EchoMuse is pinned by commit and file hashes (08.12.2026): a changed main branch
# can't slip into an install. Update deliberately, with the hashes and image digest.
EM_COMMIT=7a73e8a41553ffaf070ea11f4ecbe5f21c46aee2
RAW=https://raw.githubusercontent.com/wilbowes/EchoMuse/$EM_COMMIT/controller
EM_COMPOSE_SHA=695616d9888fec8d1ca5b9c266246b812f9a233242d180360a97c3679936afe1
EM_ENV_SHA=d3debe48869cd5f86aad45a7b4cf1756335ae1dd9e63699841978dbc3edf9252
EM_IMAGE=ghcr.io/wilbowes/echomuse-controller@sha256:7d35dbdf9551718591f2049d66eba91385dacc8f8538c7c0e63839a982829d54
BIN="${DV_BIN:-$ROOT/bin/dotvoice-armv7}"
CFG="${DV_CONFIG:-$LOCAL/dotvoice.toml}"
ENVF="${DV_ENV:-$LOCAL/dotvoice.env}"
AUTH="$LOCAL/codex-auth.json"
GROK_AUTH="$LOCAL/grok-auth.json"
SPS="${SPS_BIN:-$ROOT/bin/shairport-sync-armv7}"
DROPBEAR="${DROPBEAR_BIN:-$ROOT/bin/dropbear-armv7}"
WAIT_S="${DV_VERIFY_S:-60}"
OWW=/data/local/share/echomuse/oww

ok() { echo "  ok       $*"; }
bad() { echo "  ERROR    $*" >&2; FAIL=1; }
warn() { echo "  WARNING  $*"; }

sha() { { sha256sum "$1" 2>/dev/null || shasum -a 256 "$1"; } | cut -d' ' -f1; }

# Download a file and check its SHA-256; a mismatch leaves nothing behind.
fetch_pinned() {
  curl -fsSL -o "$2.part" "$1" || die "download failed: $1"
  got=$(sha "$2.part")
  [ "$got" = "$3" ] || { rm -f "$2.part"; die "SHA-256 mismatch for $1: $got"; }
  mv "$2.part" "$2"
}

my_ip() {
  if [ -n "${SERVER_IP:-}" ]; then echo "$SERVER_IP"; return; fi
  case "$(uname)" in
    Darwin) ipconfig getifaddr en0 2>/dev/null || ipconfig getifaddr en1 ;;
    *) ip route get 1.1.1.1 2>/dev/null | sed -n 's/.* src \([0-9.]*\).*/\1/p' ;;
  esac
}

# HOME_CONTROLLER goes into a command on the Echo in quotes: host:port only.
case "${HOME_CONTROLLER:-}" in
  "") ;;
  *[!A-Za-z0-9.:_-]*|*:|:*|*[!0-9]) echo "HOME_CONTROLLER must be host:port" >&2; exit 2 ;;
esac

# Put a local file on the Echo through the ssh pipe (works with any SSH server).
put() { # put LOCAL REMOTE MODE
  remote "umask 077; cat > '$2.tmp' && chmod $3 '$2.tmp' && mv '$2.tmp' '$2'" < "$1" \
    || die "could not upload $2 (space on /data? tools/provision.sh check)"
}

# Upload only if the Echo's file differs.
put_new() { # put_new LOCAL REMOTE MODE NAME
  if [ "$(remote "sha256sum '$2' 2>/dev/null | cut -d' ' -f1" 2>/dev/null)" = "$(sha "$1")" ]; then
    ok "$4 (unchanged)"
  else
    put "$1" "$2" "$3"; ok "$4"
  fi
}

# A file the speaker changes itself (keys page, ChatGPT session refresh). $2.pushed
# holds the SHA-256 of what install uploaded last: if the speaker's copy still
# matches it, it's safe to replace; otherwise the speaker's copy is newer.
put_kept() { # put_kept LOCAL REMOTE NAME
  want=$(sha "$1")
  st=$(remote "f='$2'; [ -f \"\$f\" ] || { echo none; exit 0; }
    cur=\$(sha256sum \"\$f\" | cut -d' ' -f1)
    [ \"\$cur\" = \"\$(cat \"\$f.pushed\" 2>/dev/null)\" ] && echo ours:\$cur || echo changed:\$cur") || st=""
  case "$st" in
    "") die "no SSH to $ECHO" ;;
    *:"$want") ok "$3 (unchanged)" ;;
    changed:*)
      if [ "${DV_FORCE_PUSH:-0}" = 1 ]; then
        remote "cp '$2' '$2.prev'"; put "$1" "$2" 600; ok "$3 (replaced, the speaker's copy is $2.prev)"
      else
        warn "$3: kept the speaker's copy, it changed there since the last install (DV_FORCE_PUSH=1 replaces it)"
        return 0
      fi ;;
    *) put "$1" "$2" 600; ok "$3" ;;
  esac
  remote "echo $want > '$2.pushed'"
}

# Files on this computer: present, intact, keys not readable by others.
# need_key VAR ENGINE: the key is in the local env, or already on the speaker (keys page).
need_key() {
  if grep -q "^$1=..*" "$ENVF" 2>/dev/null; then ok "$1 is set"
  elif [ -n "${ECHO:-}" ] && remote "grep -q '^$1=..*' /data/local/etc/dotvoice.env" 2>/dev/null; then
    ok "$1 is on the speaker"
  else warn "no $1 yet: $2 answers once it is on the speaker's page (Keys) or in $ENVF"; fi
}

preflight() {
  echo "Files on this computer:"
  FAIL=0
  [ -f "$BIN" ] && ok "$BIN" || bad "no $BIN: tools/fetch-release.sh (or tools/build-release.sh)"
  for f in "$CFG" "$ENVF"; do
    [ -f "$f" ] && ok "$f" || bad "no $f: tools/provision.sh init"
  done
  for b in "$BIN" "$SPS" "$DROPBEAR"; do
    [ -f "$b" ] && [ -f "$b.sha256" ] || continue
    if [ "$(sha "$b")" = "$(cut -d' ' -f1 < "$b.sha256")" ]; then ok "checksum $(basename "$b")"
    else bad "$(basename "$b") is damaged: checksum differs from $b.sha256 (download it again)"; fi
  done
  if [ -f "$ENVF" ]; then
    if [ "$(ls -l "$ENVF" | cut -c5-10)" = "------" ]; then ok "dotvoice.env is private"
    else warn "others can read dotvoice.env: chmod 600 $ENVF"; fi
  fi
  case "$(sed -n 's/^engine *= *"\([a-z_]*\)".*/\1/p' "$CFG" 2>/dev/null | head -1)" in
    gemini_live) need_key GEMINI_API_KEY gemini_live ;;
    openai_realtime) need_key OPENAI_API_KEY openai_realtime ;;
  esac
  if [ -f "$CFG" ] && grep -q '^engine *= *"chatgpt' "$CFG" && [ ! -f "$AUTH" ]; then
    if [ -n "${ECHO:-}" ] && remote "[ -s /data/local/etc/dotvoice/codex-auth.json ]" 2>/dev/null; then
      ok "ChatGPT session is on the speaker"
    else
      warn "no ChatGPT session yet: tools/chatgpt-login.sh, before or after install"
    fi
  fi
  if [ -f "$CFG" ] && grep -q '^engine *= *"grok_bot"' "$CFG" && [ ! -f "$GROK_AUTH" ]; then
    if [ -n "${ECHO:-}" ] && remote "[ -s /data/local/etc/dotvoice/grok-auth.json ]" 2>/dev/null; then
      ok "Grok Bot sign-in is on the speaker"
    else
      warn "no Grok Bot sign-in yet: tools/grok-login.sh, before or after install"
    fi
  fi
  [ "$FAIL" = 0 ] || die "fix the files above and run again"
}

# The Echo: access, OS, space, memory, models, clock.
check() {
  echo "Echo $ECHO:"
  FAIL=0
  out=$(remote 'echo ssh-ok' 2>/dev/null) || out=""
  [ "$out" = "ssh-ok" ] || die "no SSH to root@$ECHO: connect the Echo by USB and run python3 tools/bootstrap-ssh.py; same network; right IP"
  ok "SSH"
  info=$(remote '
    d=/data/local/share/echomuse/oww
    echo "fireos=$([ -e /dev/__properties__ ] && echo 1 || echo 0)"
    echo "arch=$(uname -m)"
    echo "free_kb=$(df -Pk /data 2>/dev/null | tail -n 1 | awk "{print \$4}")"
    echo "mem_kb=$(sed -n "s/^MemAvailable: *\([0-9]*\).*/\1/p" /proc/meminfo)"
    echo "models=$(ls $d 2>/dev/null | grep -c "\.onnx$")"
    echo "ort=$([ -f $d/libonnxruntime.so ] && echo 1 || echo 0)"
    echo "year=$(date +%Y)"
    echo "start=$([ -f /data/local/bin/start_server.sh ] && echo 1 || echo 0)"' 2>/dev/null)
  val() { echo "$info" | sed -n "s/^$1=//p"; }
  if [ "$(val fireos)" = 0 ]; then ok "emOS"; else bad "the Echo runs FireOS: dotvoice needs emOS (EchoMuse setup, tools/provision.sh up)"; fi
  case "$(val arch)" in armv7*|armv8*|aarch64) ok "CPU $(val arch)" ;; *) bad "CPU $(val arch): needs ARM (Echo Dot 2)" ;; esac
  if [ "$(val start)" = 1 ]; then ok "EchoMuse start_server.sh present"; else bad "no /data/local/bin/start_server.sh: the EchoMuse setup didn't finish"; fi
  free=$(val free_kb); free=${free:-0}
  if [ "$free" -ge 40000 ]; then ok "free on /data: $((free / 1024)) MB"; else bad "free on /data $((free / 1024)) MB, needs 40"; fi
  mem=$(val mem_kb); mem=${mem:-0}
  if [ "$mem" -ge 100000 ]; then ok "free memory: $((mem / 1024)) MB"; else bad "free memory $((mem / 1024)) MB, needs 100: reboot the Echo"; fi
  if [ "$(val ort)" = 1 ] && [ "$(val models)" -ge 3 ]; then ok "wake word models: $(val models)"
  else bad "no wake word models: EchoMuse dashboard → Config → Wake word → On this Echo, wait for the download"; fi
  y=$(val year); y=${y:-0}
  if [ "$y" -ge 2025 ]; then ok "clock: year $y"; else warn "the Echo clock is off ($y): dotvoice sets it by SNTP after start"; fi
  [ "$FAIL" = 0 ] || die "the Echo is not ready, see the errors above"
}

# FROM: log size before the restart, so a registration line of the previous run
# doesn't count (the log keeps growing across restarts; trimmed logs restart at 0).
verify() {
  echo "dotvoice on $ECHO (waiting up to $WAIT_S s):"
  FAIL=0
  i=0
  from=${FROM:-0}
  while :; do
    st=$(remote "FROM=$from"'
      s=$(wc -c < /tmp/dotvoice.log 2>/dev/null || echo 0); [ "${s:-0}" -lt "$FROM" ] && FROM=0
      for p in /proc/[0-9]*; do tr "\0" " " < $p/cmdline 2>/dev/null; echo; done | grep -q "bin/dotvoice edge" && echo proc=1 || echo proc=0
      grep -qi ":223F 00000000:0000 0A" /proc/net/tcp && echo edge=1 || echo edge=0
      grep -qi ":1E15 0*:0000 0A" /proc/net/tcp /proc/net/tcp6 2>/dev/null && echo api=1 || echo api=0
      tail -c +$((FROM + 1)) /tmp/dotvoice.log 2>/dev/null | grep -qiE "Echo (registered|зарегистрировалась)" && echo reg=1 || echo reg=0
      grep -q dotvoice-autostart /data/local/bin/start_server.sh 2>/dev/null && echo auto=1 || echo auto=0' 2>/dev/null) || st=""
    case "$st" in *proc=1*reg=1*) break ;; esac
    [ "$i" -ge "$WAIT_S" ] && break
    sleep 5; i=$((i + 5))
  done
  [ -n "$st" ] || die "no SSH to $ECHO"
  case "$st" in *proc=1*) ok "dotvoice is running" ;; *) bad "dotvoice is not running: tools/provision.sh logs" ;; esac
  case "$st" in *edge=1*) ok "edge listens on 127.0.0.1:8767" ;; *) bad "port 8767 not listening: tools/provision.sh logs" ;; esac
  case "$st" in *auto=1*) ok "autostart line in start_server.sh" ;; *) bad "no autostart line: ssh root@$ECHO sh /data/local/bin/edge-autostart.sh install" ;; esac
  case "$st" in *reg=1*) ok "the Echo firmware connected to dotvoice" ;;
    *) bad "the firmware didn't connect: if the EchoMuse controller still runs, tools/provision.sh down; otherwise unplug the Echo for 5 s and run verify again" ;; esac
  case "$st" in *api=1*) ok "page and API: http://$ECHO:7701" ;; *) warn "port 7701 not listening: [control] is off, or DV_FW_TCP is missing in dotvoice.env" ;; esac
  errs=$(remote 'grep -E " (ERROR|WARN) " /tmp/dotvoice.log 2>/dev/null | tail -n 5' 2>/dev/null || true)
  [ -z "$errs" ] || { warn "last warnings in the log:"; echo "$errs" | sed 's/^/           /'; }
  [ "$FAIL" = 0 ] || die "dotvoice is not fully working, see above"
  echo "Done: say the wake word. The speaker's page: tools/provision.sh page prints its link and the Keys password."
}

target() { [ -n "${1:-}" ] && ECHO=$1; need_echo; }

case "${1:-}" in
  up)
    command -v docker >/dev/null || die "Docker is needed"
    mkdir -p "$DIR" && cd "$DIR"
    if [ ! -f docker-compose.deploy.yml ]; then
      fetch_pinned "$RAW/docker-compose.deploy.yml" docker-compose.deploy.yml "$EM_COMPOSE_SHA"
      # Their compose uses the latest tag -> the same image by digest.
      sed "s|ghcr.io/wilbowes/echomuse-controller:latest|$EM_IMAGE|" docker-compose.deploy.yml > dc.tmp &&
        mv dc.tmp docker-compose.deploy.yml
    fi
    [ -f .env ] || { fetch_pinned "$RAW/.env.example" .env "$EM_ENV_SHA"; chmod 600 .env; }
    ip=$(my_ip)
    [ -n "$ip" ] || die "could not find this computer's IP: set SERVER_IP"
    if grep -q '^SERVER_IP=' .env; then
      sed "s/^SERVER_IP=.*/SERVER_IP=$ip/" .env > .env.tmp && mv .env.tmp .env
    else
      echo "SERVER_IP=$ip" >> .env
    fi
    docker compose -f docker-compose.deploy.yml up -d
    echo "Controller: http://$ip:8768 (Chrome). The wizard: Echo over USB, emOS, Wi-Fi, approve the speaker."
    echo "Then in the dashboard: Config → Wake word → On this Echo (the models download to the Echo)."
    echo "Then: python3 tools/bootstrap-ssh.py (Echo still on USB)." ;;
  init)
    mkdir -p "$LOCAL"
    eng=${2:-chatgpt}
    case "$eng" in chatgpt|chatgpt_dot|gemini_live|openai_realtime|pipeline|grok_bot) ;;
      *) die "unknown engine $eng: chatgpt, chatgpt_dot, gemini_live, openai_realtime, pipeline or grok_bot" ;; esac
    if [ -f "$CFG" ]; then echo "$CFG exists, left as is"; else
      sed "s/^engine = \"chatgpt\"/engine = \"$eng\"/" "$ROOT/deploy/dotvoice.toml" > "$CFG"
      echo "created $CFG (engine: $eng)"; fi
    if [ -f "$ENVF" ]; then echo "$ENVF exists, left as is"; else
      umask 077
      tok=$(python3 -c 'import secrets; print(secrets.token_hex(16))')
      cat > "$ENVF" <<EOT
# dotvoice keys on the Echo: only here, never in the toml. Mode 600.
# Page and API token (paste it on http://ECHO:7701 the first time).
DOTVOICE_CONTROL_TOKEN=$tok
# Other engines need their keys:
# OPENAI_API_KEY=
# GEMINI_API_KEY=
# ANTHROPIC_API_KEY=
# OPENROUTER_API_KEY=
# ELEVENLABS_API_KEY=
# Ports opened in the emOS firewall: 7701 page; AirPlay 5000 and UDP 6001:6011.
DV_FW_TCP="7701 5000"
DV_FW_UDP="6001:6011"
EOT
      echo "created $ENVF (600) with a panel token"
    fi
    case "$eng" in
      chatgpt) [ -f "$AUTH" ] || echo "next: tools/chatgpt-login.sh (ChatGPT session for the speaker)" ;;
      chatgpt_dot) echo "next: set [chatgpt] dot_id in $CFG, then tools/chatgpt-login.sh" ;;
      grok_bot) echo "next: tools/grok-login.sh (sign-in for the speaker, prints your Bots), then set [grok_bot] agent_id in $CFG" ;;
      gemini_live) echo "key: GEMINI_API_KEY=... in $ENVF now, or on the speaker's page after install (https://aistudio.google.com/apikey)" ;;
      *) echo "key: OPENAI_API_KEY=... in $ENVF now, or on the speaker's page after install" ;;
    esac ;;
  check)
    target "${2:-}"
    check ;;
  install)
    target "${2:-}"
    preflight
    check
    echo "Uploading to the Echo:"
    remote "mkdir -p /data/local/bin /data/local/etc/dotvoice $OWW" || die "SSH dropped"
    # The old dotvoice holds the old file: stop the watchdog, it stops dotvoice.
    remote 'p=$(cat /tmp/dotvoice.lock/pid 2>/dev/null); [ -n "$p" ] && kill "$p" 2>/dev/null; sleep 1; true'
    put_new "$BIN" /data/local/bin/dotvoice 755 dotvoice
    [ -f "$SPS" ] && put_new "$SPS" /data/local/bin/shairport-sync 755 "shairport-sync (AirPlay)"
    [ -f "$DROPBEAR" ] && put_new "$DROPBEAR" /data/local/bin/dropbearmulti 755 "dropbear (SSH)"
    put_new "$ROOT/tools/edge-autostart.sh" /data/local/bin/edge-autostart.sh 755 edge-autostart.sh
    put_new "$ROOT/tools/edge-mode.sh" /data/local/bin/edge-mode.sh 755 edge-mode.sh
    for m in "$LOCAL"/wake/*.onnx; do
      [ -f "$m" ] && put_new "$m" "$OWW/$(basename "$m")" 644 "wake model $(basename "$m")"
    done
    remote "[ -f /data/local/etc/dotvoice.toml ] && cp /data/local/etc/dotvoice.toml /data/local/etc/dotvoice.toml.prev; true"
    put "$CFG" /data/local/etc/dotvoice.toml 644; ok "dotvoice.toml (the previous one: dotvoice.toml.prev)"
    put_kept "$ENVF" /data/local/etc/dotvoice.env "dotvoice.env (600)"
    [ -f "$AUTH" ] && put_kept "$AUTH" /data/local/etc/dotvoice/codex-auth.json "ChatGPT session (600)"
    [ -f "$GROK_AUTH" ] && put_kept "$GROK_AUTH" /data/local/etc/dotvoice/grok-auth.json "Grok Bot sign-in (600)"
    remote '/data/local/bin/dotvoice --version' >/dev/null 2>&1 \
      || die "dotvoice does not run on the Echo: bin/dotvoice-armv7 must be the armv7 build"
    remote "set -a; . /data/local/etc/dotvoice.env; set +a; /data/local/bin/dotvoice check-config --config /data/local/etc/dotvoice.toml" \
      || die "config error (see above): fix $CFG and run install again"
    ok "config checked"
    FROM=$(remote 'wc -c < /tmp/dotvoice.log 2>/dev/null || echo 0' 2>/dev/null | tr -dc 0-9)
    remote "HOME_CONTROLLER='${HOME_CONTROLLER:-}' sh /data/local/bin/edge-mode.sh on" || die "edge-mode.sh on failed"
    verify ;;
  verify)
    target "${2:-}"
    verify ;;
  logs)
    target "${2:-}"
    remote 'tail -n 60 /tmp/dotvoice.log' ;;
  page)
    target "${2:-}"
    t=$(panel_token)
    [ -n "$t" ] || die "no DOTVOICE_CONTROL_TOKEN on the Echo yet: dotvoice writes one at its first start (tools/provision.sh verify)"
    echo "http://$ECHO:7701/#token=$t"
    pw=$(remote 'grep "^DOTVOICE_KEYS_PASSWORD=" /data/local/etc/dotvoice.env 2>/dev/null | cut -d= -f2-' 2>/dev/null | tr -d '"\r')
    [ -z "$pw" ] || echo "Keys tab password: $pw" ;;
  rollback)
    target "${2:-}"
    remote "HOME_CONTROLLER='${HOME_CONTROLLER:-}' sh /data/local/bin/edge-mode.sh off"
    echo "dotvoice is off. The Echo goes back to the EchoMuse controller (tools/provision.sh up)." ;;
  down)
    cd "$DIR" && docker compose -f docker-compose.deploy.yml down
    echo "Controller stopped. Its data is in $DIR/data." ;;
  *) sed -n '2,25p' "$0"; exit 2 ;;
esac
