#!/usr/bin/env python3
"""Spotify Authorization Code login & refresh-token checker for dotvoice.

Правила Spotify 2026 (docs/LOG.md, S1):
- Redirect URI обязан использовать loopback IP (http://127.0.0.1:8888/callback),
  имя localhost запрещено.
- Scopes: user-read-playback-state user-modify-playback-state user-read-currently-playing.
- Токены и client_secret никогда не печатаются в stdout/stderr и хранятся в
  dotvoice.env с правами 600.

Использование:
  python3 tools/spotify-login.py                  # вход в браузере, запись в dotvoice.env
  python3 tools/spotify-login.py --check          # проверка refresh token -> «ОК»
  python3 tools/spotify-login.py --env путь.env   # другой файл env
"""

from __future__ import annotations

import argparse
import base64
import html
import http.server
import json
import os
import re
import secrets
import sys
import urllib.error
import urllib.parse
import urllib.request

DEFAULT_ENV = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", "dotvoice.env"))
DEFAULT_PORT = 8888
SCOPES = "user-read-playback-state user-modify-playback-state user-read-currently-playing"
ACCOUNTS_URL = os.environ.get("SPOTIFY_ACCOUNTS_URL", "https://accounts.spotify.com").rstrip("/")
if not ACCOUNTS_URL.startswith("https://") and not ACCOUNTS_URL.startswith("http://127.0.0.1"):
    raise SystemExit("SPOTIFY_ACCOUNTS_URL должен быть https://")


def load_env(path: str) -> dict[str, str]:
    vals: dict[str, str] = {}
    if not os.path.exists(path):
        return vals
    with open(path, "r", encoding="utf-8") as f:
        for line in f:
            s = line.strip()
            if not s or s.startswith("#") or "=" not in s:
                continue
            k, v = s.split("=", 1)
            k = k.strip()
            v = v.strip()
            if len(v) >= 2 and v[0] == v[-1] and v[0] in ("'", '"'):
                v = v[1:-1]
            vals[k] = v
    return vals


def save_env_keys(path: str, updates: dict[str, str]) -> None:
    lines: list[str] = []
    if os.path.exists(path):
        with open(path, "r", encoding="utf-8") as f:
            lines = f.read().splitlines()

    # dotvoice.env читает shell (`. file` в edge-autostart.sh от root):
    # значение только из безопасных символов, без $, `, ;, кавычек и переводов строк.
    for k, v in updates.items():
        if not re.fullmatch(r"[A-Za-z0-9._~+/=:-]*", v):
            raise SystemExit(f"{k}: недопустимые символы в значении, не записываю")
    seen: set[str] = set()
    out: list[str] = []
    for line in lines:
        stripped = line.strip()
        replaced = False
        for k, v in updates.items():
            if stripped.startswith(f"{k}=") or stripped.startswith(f"# {k}=") or stripped.startswith(f"#{k}="):
                if k not in seen:
                    out.append(f"{k}={v}")
                    seen.add(k)
                replaced = True
                break
        if not replaced:
            out.append(line)

    for k, v in updates.items():
        if k not in seen:
            out.append(f"{k}={v}")

    tmp = f"{path}.tmp.{os.getpid()}"
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as f:
            f.write("\n".join(out) + "\n")
        os.chmod(tmp, 0o600)
        os.replace(tmp, path)
    except Exception:
        try:
            os.unlink(tmp)
        except OSError:
            pass
        raise


def token_request(client_id: str, client_secret: str, form: dict[str, str]) -> dict:
    basic = base64.b64encode(f"{client_id}:{client_secret}".encode("utf-8")).decode("ascii")
    body = urllib.parse.urlencode(form).encode("utf-8")
    req = urllib.request.Request(
        f"{ACCOUNTS_URL}/api/token",
        data=body,
        headers={
            "Authorization": f"Basic {basic}",
            "Content-Type": "application/x-www-form-urlencoded",
        },
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=15) as resp:
            return json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as e:
        err_code = e.code
        err_name = "http_error"
        try:
            payload = json.loads(e.read().decode("utf-8"))
            err_name = payload.get("error") or err_name
            desc = payload.get("error_description") or ""
            if desc:
                err_name = f"{err_name}: {desc}"
        except Exception:
            pass
        raise SystemExit(f"ОШИБКА Spotify token endpoint (HTTP {err_code}): {err_name}")
    except Exception as e:
        raise SystemExit(f"ОШИБКА сети при запросе токена Spotify: {e}")


def check_token(env_path: str) -> None:
    env = load_env(env_path)
    cid = env.get("SPOTIFY_CLIENT_ID") or os.environ.get("SPOTIFY_CLIENT_ID", "")
    csec = env.get("SPOTIFY_CLIENT_SECRET") or os.environ.get("SPOTIFY_CLIENT_SECRET", "")
    rtok = env.get("SPOTIFY_REFRESH_TOKEN") or os.environ.get("SPOTIFY_REFRESH_TOKEN", "")
    missing = [
        name
        for name, val in (
            ("SPOTIFY_CLIENT_ID", cid),
            ("SPOTIFY_CLIENT_SECRET", csec),
            ("SPOTIFY_REFRESH_TOKEN", rtok),
        )
        if not val
    ]
    if missing:
        raise SystemExit(f"ОШИБКА: в {env_path} не заданы: {', '.join(missing)}")

    data = token_request(cid, csec, {"grant_type": "refresh_token", "refresh_token": rtok})
    if not data.get("access_token"):
        raise SystemExit("ОШИБКА: Spotify не вернул access_token")
    # Если Spotify ротировал refresh_token — сохраняем новый.
    if data.get("refresh_token") and data["refresh_token"] != rtok:
        save_env_keys(env_path, {"SPOTIFY_REFRESH_TOKEN": data["refresh_token"]})
    print("ОК")


def login_flow(env_path: str, port: int) -> None:
    env = load_env(env_path)
    cid = env.get("SPOTIFY_CLIENT_ID") or os.environ.get("SPOTIFY_CLIENT_ID", "")
    csec = env.get("SPOTIFY_CLIENT_SECRET") or os.environ.get("SPOTIFY_CLIENT_SECRET", "")
    if not cid or not csec:
        raise SystemExit(
            f"ОШИБКА: сначала впишите SPOTIFY_CLIENT_ID и SPOTIFY_CLIENT_SECRET в {env_path} (chmod 600)"
        )

    redirect_uri = f"http://127.0.0.1:{port}/callback"
    state = secrets.token_urlsafe(24)
    params = urllib.parse.urlencode(
        {
            "response_type": "code",
            "client_id": cid,
            "scope": SCOPES,
            "redirect_uri": redirect_uri,
            "state": state,
            "show_dialog": "true",
        }
    )
    auth_url = f"{ACCOUNTS_URL}/authorize?{params}"

    result: dict[str, str | None] = {"code": None, "error": None}

    class CallbackHandler(http.server.BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            parsed = urllib.parse.urlparse(self.path)
            if parsed.path != "/callback":
                self.send_error(404)
                return
            qs = urllib.parse.parse_qs(parsed.query)
            got_state = (qs.get("state") or [""])[0]
            if not secrets.compare_digest(got_state.encode(), state.encode()):
                # Чужой или повторный запрос: не прерывать ожидание настоящего входа.
                msg = "Ошибка проверки state. Закройте вкладку и повторите вход."
                code = 400
            elif "error" in qs:
                result["error"] = qs["error"][0]
                msg = f"Spotify вернул ошибку: {html.escape(qs['error'][0])}"
                code = 400
            elif "code" in qs:
                result["code"] = qs["code"][0]
                msg = "Вход в Spotify выполнен. Эту вкладку можно закрыть."
                code = 200
            else:
                result["error"] = "missing_code"
                msg = "Нет параметра code."
                code = 400

            body = (
                "<!doctype html><meta charset=utf-8>"
                f"<body style='font-family:sans-serif;padding:2rem'><h3>{msg}</h3></body>"
            ).encode("utf-8")
            self.send_response(code)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, format: str, *args) -> None:
            pass

    server = http.server.HTTPServer(("127.0.0.1", port), CallbackHandler)
    print(f"Redirect URI (проверьте, что точно такой указан в Spotify Dashboard): {redirect_uri}")
    print("\nОткройте эту ссылку в браузере и войдите в свой аккаунт Spotify Premium:\n")
    print(auth_url)
    print("\nЖду возврата от Spotify на 127.0.0.1...")
    sys.stdout.flush()

    try:
        while result["code"] is None and result["error"] is None:
            server.handle_request()
    finally:
        server.server_close()

    if result["error"]:
        raise SystemExit(f"ОШИБКА входа: {result['error']}")

    data = token_request(
        cid,
        csec,
        {
            "grant_type": "authorization_code",
            "code": result["code"] or "",
            "redirect_uri": redirect_uri,
        },
    )
    rtok = data.get("refresh_token")
    if not rtok:
        raise SystemExit("ОШИБКА: Spotify не вернул refresh_token")

    save_env_keys(
        env_path,
        {
            "SPOTIFY_CLIENT_ID": cid,
            "SPOTIFY_CLIENT_SECRET": csec,
            "SPOTIFY_REFRESH_TOKEN": rtok,
        },
    )
    print(f"Готово: refresh token сохранён в {env_path} (права 600). Проверка: python3 tools/spotify-login.py --check")


def main() -> None:
    p = argparse.ArgumentParser(description="Вход в Spotify (Authorization Code flow) для dotvoice.")
    p.add_argument("--env", default=DEFAULT_ENV, help="Путь к dotvoice.env")
    p.add_argument("--port", type=int, default=DEFAULT_PORT, help="Порт 127.0.0.1 для callback (по умолчанию 8888)")
    p.add_argument("--check", action="store_true", help="Проверить refresh token и вывести «ОК»")
    args = p.parse_args()
    if args.check:
        check_token(args.env)
    else:
        login_flow(args.env, args.port)


if __name__ == "__main__":
    main()
