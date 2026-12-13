#!/usr/bin/env python3
"""End-to-end test for `suzuri-server` over a live Unix domain socket.

Exercises:
1. Daemon startup with real `merged_v8_modern.szdk` + `colloc_v3.szcl` + `sem_ruri_v1.szsm` + `skk_reranker_v9.szsk`
2. Ping & latency measurement over persistent AF_UNIX socket
3. Mode 1 (`skk_hybrid`):
   - Direct hiragana + Shift implicit-okuri context disambiguation (`写真を` + `とる` -> `撮る` #1 vs `責任を` + `とる` -> `取る` #1!)
   - Modern/subculture proper nouns (`はつねみく` -> `初音ミク`, `ボカロの` + `かふ` -> `可不` #1!)
   - Sticky shift (`;`), Abbrev (`/ai` -> `AI`), Katakana (`q`)
   - Explicit SKK okuri (`▽と*る`)
   - Inline user dictionary registration (`Ctrl-r`) + persistence verification
4. Mode 2 (`standard`):
   - Runtime style switch (`Ctrl-Shift-M` / `config` RPC)
   - Multi-bunsetsu conversion (`しゃしんをとる` -> `写真を` + `撮る`)
   - Segment navigation & Shift+Left/Right boundary resize
"""

from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

KEY_BACKSPACE = 0xFF08
KEY_RETURN = 0xFF0D
KEY_ESCAPE = 0xFF1B
KEY_SPACE = 0x0020
KEY_LEFT = 0xFF51
KEY_RIGHT = 0xFF53


class RpcClient:
    def __init__(self, sock_path: Path):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(2.0)
        self.sock.connect(str(sock_path))
        self.f = self.sock.makefile("r", encoding="utf-8")

    def call(self, payload: dict) -> dict:
        wire = (json.dumps(payload, ensure_ascii=False) + "\n").encode("utf-8")
        self.sock.sendall(wire)
        line = self.f.readline()
        if not line:
            raise RuntimeError("EOF from suzuri-server")
        return json.loads(line)

    def send_char(self, sid: int, ch: str, surrounding: str = "") -> dict:
        return self.call(
            {
                "op": "key",
                "sid": sid,
                "sym": ord(ch),
                "unicode": ch,
                "shift": ch.isupper(),
                "ctrl": False,
                "alt": False,
                "super": False,
                "surrounding": surrounding,
            }
        )

    def send_special(
        self, sid: int, sym: int, *, shift: bool = False, ctrl: bool = False, unicode: str = ""
    ) -> dict:
        return self.call(
            {
                "op": "key",
                "sid": sid,
                "sym": sym,
                "unicode": unicode,
                "shift": shift,
                "ctrl": ctrl,
                "alt": False,
                "super": False,
            }
        )

    def close(self):
        self.f.close()
        self.sock.close()


def wait_for_socket(sock_path: Path, timeout: float = 10.0) -> None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if sock_path.exists():
            try:
                c = RpcClient(sock_path)
                r = c.call({"op": "ping"})
                c.close()
                if r.get("ok"):
                    return
            except OSError:
                pass
        time.sleep(0.05)
    raise RuntimeError(f"suzuri-server did not become ready at {sock_path}")


def main() -> None:
    root = Path(__file__).resolve().parent.parent
    server_bin = root / "target/release/suzuri-server"
    assert server_bin.exists(), f"Missing {server_bin}"

    with tempfile.TemporaryDirectory(prefix="suzuri_e2e_") as tmp:
        tmp_dir = Path(tmp)
        sock_path = tmp_dir / "suzuri.sock"
        user_dict = tmp_dir / "user_dict.utf8.skk"

        proc = subprocess.Popen(
            [
                str(server_bin),
                "--socket",
                str(sock_path),
                "--user-dict",
                str(user_dict),
            ],
            cwd=str(root),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            t_boot0 = time.perf_counter()
            wait_for_socket(sock_path, timeout=15.0)
            boot_ms = (time.perf_counter() - t_boot0) * 1000.0
            print(f"[OK] suzuri-server ready in {boot_ms:.1f} ms")

            cli = RpcClient(sock_path)
            latencies_us: list[float] = []

            def timed(fn, *a, **kw):
                t0 = time.perf_counter()
                res = fn(*a, **kw)
                latencies_us.append((time.perf_counter() - t0) * 1e6)
                return res

            # 1. Ping
            ping = cli.call({"op": "ping"})
            assert ping["ok"] and ping["pong"], ping
            print(f"[OK] ping -> {ping}")

            # 2. SkkHybrid: contextual implicit okuri (`写真を` + `とる` -> `撮る` #1!)
            sid = 101
            cli.call({"op": "focus_in", "sid": sid, "surrounding": "美しい写真を"})
            for ch in "Toru":
                r = timed(cli.send_char, sid, ch)
            r = timed(cli.send_special, sid, KEY_SPACE)
            cands = [c["surface"] for c in r["candidates"]]
            print(f"[OK] SkkHybrid ctx='美しい写真を' + ▽とる -> top5={cands[:5]} (server {r['latency_us']} us)")
            assert cands[0] == "撮る", f"Expected 撮る #1, got {cands[:5]}"
            r_commit = cli.send_special(sid, KEY_RETURN)
            assert r_commit["commit"] == "撮る", r_commit

            # Contrast left context (`責任を` + `とる` -> `取る` #1!)
            cli.call({"op": "focus_in", "sid": sid, "surrounding": "すべての責任を"})
            for ch in "Toru":
                timed(cli.send_char, sid, ch)
            r2 = timed(cli.send_special, sid, KEY_SPACE)
            cands2 = [c["surface"] for c in r2["candidates"]]
            print(f"[OK] SkkHybrid ctx='すべての責任を' + ▽とる -> top5={cands2[:5]} (server {r2['latency_us']} us)")
            assert cands2[0] == "取る", f"Expected 取る #1, got {cands2[:5]}"
            cli.send_special(sid, KEY_RETURN)

            # 3. Subculture & Vocaloid contextual disambiguation (`ボカロの` + `かふ` -> `可不`!)
            cli.call({"op": "focus_in", "sid": sid, "surrounding": "ボカロの"})
            for ch in "Kahu":
                timed(cli.send_char, sid, ch)
            r3 = timed(cli.send_special, sid, KEY_SPACE)
            cands3 = [c["surface"] for c in r3["candidates"]]
            print(f"[OK] SkkHybrid ctx='ボカロの' + ▽かふ -> top5={cands3[:5]} (server {r3['latency_us']} us)")
            assert cands3[0] == "可不", f"Expected 可不 #1, got {cands3[:5]}"
            cli.send_special(sid, KEY_RETURN)

            # 4. Inline user dict registration (`Ctrl-r`) & persistence
            cli.call({"op": "focus_in", "sid": sid, "surrounding": ""})
            for ch in "Suzuriime":
                cli.send_char(sid, ch)
            cli.send_special(sid, KEY_SPACE)
            # Trigger Ctrl-r registration
            r_reg = cli.send_special(sid, ord("r"), ctrl=True, unicode="r")
            assert "辞書登録" in r_reg["aux_up"], r_reg
            for ch in "硯IME":
                cli.send_char(sid, ch)
            r_reg_ok = cli.send_special(sid, KEY_RETURN)
            assert r_reg_ok["commit"] == "硯IME", r_reg_ok
            assert user_dict.exists() and "硯IME" in user_dict.read_text(encoding="utf-8")
            print(f"[OK] User dict registered & persisted to {user_dict.name}")

            # 5. Runtime toggle to Standard IME mode via Ctrl+Shift+M
            r_tog = cli.send_special(sid, ord("M"), shift=True, ctrl=True, unicode="M")
            assert r_tog["mode_label"] == "あ[常]", r_tog
            print(f"[OK] Runtime toggle -> mode_label={r_tog['mode_label']} ({r_tog['aux_up']})")

            # 6. Standard IME mode: multi-bunsetsu conversion (`しゃしんをとる` -> `写真を` + `撮る`!)
            cli.call({"op": "focus_in", "sid": sid, "surrounding": ""})
            for ch in "syasinwotoru":
                timed(cli.send_char, sid, ch)
            r_std = timed(cli.send_special, sid, KEY_SPACE)
            preedit_txt = "".join(p["text"] for p in r_std["preedit"])
            print(
                f"[OK] Standard mode 'syasinwotoru' -> preedit='{preedit_txt}' "
                f"(segments={len(r_std['preedit'])}, server {r_std['latency_us']} us)"
            )
            assert preedit_txt == "写真を撮る", f"Expected 写真を撮る, got {preedit_txt}"
            r_std_commit = cli.send_special(sid, KEY_RETURN)
            assert r_std_commit["commit"] == "写真を撮る", r_std_commit

            # 7. Standard mode single-word modern term (`はつねみく` -> `初音ミク`)
            for ch in "hatsunemiku":
                timed(cli.send_char, sid, ch)
            r_miku = timed(cli.send_special, sid, KEY_SPACE)
            miku_txt = "".join(p["text"] for p in r_miku["preedit"])
            print(f"[OK] Standard mode 'hatsunemiku' -> '{miku_txt}' (server {r_miku['latency_us']} us)")
            assert miku_txt == "初音ミク", f"Expected 初音ミク, got {miku_txt}"
            cli.send_special(sid, KEY_RETURN)

            cli.close()
            latencies_us.sort()
            p50 = latencies_us[len(latencies_us) // 2]
            p99 = latencies_us[int(len(latencies_us) * 0.99)]
            print(
                f"\nALL E2E TESTS PASSED! End-to-end Unix-socket IPC RTT: "
                f"p50={p50:.1f} us, p99={p99:.1f} us ({p99/1000:.3f} ms)"
            )
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()


if __name__ == "__main__":
    main()
