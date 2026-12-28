#!/usr/bin/env python3
"""Comprehensive end-to-end test for `suzuri-server` over a live Unix domain socket.

Tests ALL 12 features + Meltype-style bilingual Shift (`▽`) mode!
"""

from __future__ import annotations

import json
import socket
import subprocess
import tempfile
import time
from pathlib import Path

KEY_BACKSPACE = 0xFF08
KEY_TAB = 0xFF09
KEY_RETURN = 0xFF0D
KEY_ESCAPE = 0xFF1B
KEY_SPACE = 0x0020
KEY_LEFT = 0xFF51
KEY_RIGHT = 0xFF53
KEY_F8 = 0xFFC5
KEY_F9 = 0xFFC6
KEY_F10 = 0xFFC7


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


def wait_for_socket(sock_path: Path, timeout: float = 15.0) -> None:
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
        history_file = tmp_dir / "history.tsv"
        keymap_file = tmp_dir / "keymap.tsv"

        proc = subprocess.Popen(
            [
                str(server_bin),
                "--socket",
                str(sock_path),
                "--user-dict",
                str(user_dict),
                "--history",
                str(history_file),
                "--keymap-tsv",
                str(keymap_file),
            ],
            cwd=str(root),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            t_boot0 = time.perf_counter()
            wait_for_socket(sock_path, timeout=15.0)
            print(f"[OK] suzuri-server ready in {(time.perf_counter() - t_boot0)*1000:.1f} ms")

            cli = RpcClient(sock_path)
            latencies_us: list[float] = []

            def timed(fn, *a, **kw):
                t0 = time.perf_counter()
                res = fn(*a, **kw)
                latencies_us.append((time.perf_counter() - t0) * 1e6)
                return res

            sid = 101
            # 1. Contextual Japanese implicit okuri
            cli.call({"op": "focus_in", "sid": sid, "surrounding": "美しい写真を"})
            for ch in "Toru":
                timed(cli.send_char, sid, ch)
            r = timed(cli.send_special, sid, KEY_SPACE)
            cands = [c["surface"] for c in r["candidates"]]
            assert cands[0] == "撮る", cands[:5]
            cli.send_special(sid, KEY_RETURN)
            print(f"[OK] SkkHybrid '美しい写真を'+▽とる -> {cands[0]} ({r['latency_us']} us)")

            cli.call({"op": "focus_in", "sid": sid, "surrounding": "すべての責任を"})
            for ch in "Toru":
                timed(cli.send_char, sid, ch)
            r2 = timed(cli.send_special, sid, KEY_SPACE)
            cands2 = [c["surface"] for c in r2["candidates"]]
            assert cands2[0] == "取る", cands2[:5]
            cli.send_special(sid, KEY_RETURN)
            print(f"[OK] SkkHybrid 'すべての責任を'+▽とる -> {cands2[0]} ({r2['latency_us']} us)")

            # 2. History persistence (#9) & Commit Undo (#4)
            assert history_file.exists() and "取る" in history_file.read_text(encoding="utf-8")
            r_undo = cli.send_special(sid, KEY_BACKSPACE, ctrl=True)
            assert r_undo["delete_surrounding_chars"] == 2, r_undo
            assert r_undo["preedit"][0]["text"] == "▽とる", r_undo
            cli.send_special(sid, KEY_ESCAPE)
            print("[OK] #4 Commit Undo + #9 History persistence verified")

            cli.call({"op": "focus_in", "sid": sid, "surrounding": "今日は"})
            for ch in "Toru":
                cli.send_char(sid, ch)
            correction_candidates = cli.send_special(sid, KEY_SPACE)["candidates"]
            assert len(correction_candidates) > 1, correction_candidates

            cli.call({"op": "select", "sid": sid, "index": 1})
            assert any(line.split(chr(9), 1)[0] == "C" for line in history_file.read_text(encoding="utf-8").splitlines())
            cli.send_special(sid, KEY_BACKSPACE, ctrl=True)
            assert not any(line.split(chr(9), 1)[0] == "C" for line in history_file.read_text(encoding="utf-8").splitlines())
            cli.send_special(sid, KEY_ESCAPE)
            print("[OK] Correction learning + undo are persisted")

            history_before_noop_undo = history_file.read_bytes()
            history_mtime_before_noop_undo = history_file.stat().st_mtime_ns
            r_noop_undo = cli.send_special(sid, KEY_BACKSPACE, ctrl=True)
            assert r_noop_undo["delete_surrounding_chars"] == 0, r_noop_undo
            assert history_file.read_bytes() == history_before_noop_undo
            assert history_file.stat().st_mtime_ns == history_mtime_before_noop_undo
            print("[OK] No-op undo leaves persisted history untouched")


            # 3. Meltype-style Bilingual Shift mode (including initial uppercase & lowercase)!
            for raw, expected in [
                ("Google", "Google"),
                ("Rust", "Rust"),
                ("TypeScript", "TypeScript"),
                ("Github", "GitHub"),
                ("Nixos", "NixOS"),
                ("Hello", "Hello"),
                ("Vs", "VS"),
            ]:
                cli.call({"op": "focus_in", "sid": sid, "surrounding": "今日は"})
                for ch in raw:
                    timed(cli.send_char, sid, ch)
                rb = timed(cli.send_special, sid, KEY_SPACE)
                top = [c["surface"] for c in rb["candidates"]]
                assert top[0] == expected, f"{raw}: expected {expected}, got {top[:5]}"
                cli.send_special(sid, KEY_RETURN)
                print(f"[OK] Meltype Shift ▽{raw} -> {top[0]} (top3={top[:3]}, {rb['latency_us']} us)")

            # StickyShift lowercase `;hello` -> `hello` #1, `Hello` #2!
            cli.call({"op": "focus_in", "sid": sid, "surrounding": "今日は"})
            for ch in ";hello":
                timed(cli.send_char, sid, ch)
            r_lo = timed(cli.send_special, sid, KEY_SPACE)
            lo_top = [c["surface"] for c in r_lo["candidates"]]
            assert lo_top[0] == "hello" and "Hello" in lo_top[:3], lo_top[:5]
            cli.send_special(sid, KEY_RETURN)
            print(f"[OK] StickyShift ;hello -> {lo_top[:3]} ({r_lo['latency_us']} us)")

            # 3b. v10 Unified Bilingual Collision Disambiguation + 1-Edit Typo Correction!
            for ctx, raw, expected in [
                ("今日の試合は完全に", "Make", "負け"),
                ("Makefileを実行する", "Make", "make"),
                ("深い信頼と", "Ai", "愛"),
                ("最新の生成", "Ai", "AI"),
                ("日本", "Go", "語"),
                ("並行処理が得意な", "Go", "Go"),
                ("リポジトリを上げる", "Gihub", "GitHub"),
                ("型安全な言語の", "Typscript", "TypeScript"),
                ("機械学習に使う", "Pytohn", "Python"),
            ]:
                cli.call({"op": "focus_in", "sid": sid, "surrounding": ctx})
                for ch in raw:
                    timed(cli.send_char, sid, ch)
                rc = timed(cli.send_special, sid, KEY_SPACE)
                ctop = [c["surface"] for c in rc["candidates"]]
                assert ctop[0] == expected, f"{ctx}+{raw}: expected {expected}, got {ctop[:5]}"
                cli.send_special(sid, KEY_ESCAPE)
                cli.send_special(sid, KEY_ESCAPE)
                print(f"[OK] v10 Bilingual '{ctx}'+▽{raw} -> {ctop[0]} (top3={ctop[:3]}, {rc['latency_us']} us)")

            # 4. Dynamic Date & Numeric (#10)
            cli.call({"op": "focus_in", "sid": sid, "surrounding": ""})
            for ch in ";2026nenn":
                cli.send_char(sid, ch)
            rn = cli.send_special(sid, KEY_SPACE)
            ntop = [c["surface"] for c in rn["candidates"]]
            assert ntop[0] == "2026年", ntop[:5]
            cli.send_special(sid, KEY_RETURN)

            for ch in "Kyou":
                cli.send_char(sid, ch)
            rd = cli.send_special(sid, KEY_SPACE)
            dtop = [c["surface"] for c in rd["candidates"]]
            assert any("年" in s and "月" in s and "日" in s for s in dtop), dtop
            cli.send_special(sid, KEY_ESCAPE)
            cli.send_special(sid, KEY_ESCAPE)
            print(f"[OK] #10 Dynamic numeric ({ntop[0]}) + date candidates verified")

            # 5. z-symbols (#2) + Shift+L Bilingual (`Linux`!) + `la` -> `ぁ` (Latin switch OFF by default!)
            history_before_nonlearning = history_file.read_bytes()
            history_mtime_before_nonlearning = history_file.stat().st_mtime_ns
            cli.call({"op": "config", "sid": sid, "enable_history_learning": False})
            z_out = ""
            for ch in "zhzlz.":
                z_out += cli.send_char(sid, ch)["commit"]
            assert z_out == "←→…", repr(z_out)
            assert history_file.read_bytes() == history_before_nonlearning
            assert history_file.stat().st_mtime_ns == history_mtime_before_nonlearning
            cli.call({"op": "config", "sid": sid, "enable_history_learning": True})

            # With default `enable_latin_mode_switch=False`, `Shift+L` starts bilingual `▽Linux` -> `Linux`!
            for ch in "Linux":
                cli.send_char(sid, ch)
            r_lin = cli.send_special(sid, KEY_SPACE)
            assert r_lin["candidates"][0]["surface"] == "Linux", r_lin["candidates"][:3]
            cli.send_special(sid, KEY_RETURN)

            # Lowercase `la` -> `ぁ` (never accidentally trapped in `A` mode!)
            la_out = cli.send_char(sid, "l")["commit"] + cli.send_char(sid, "a")["commit"]
            assert la_out == "ぁ", repr(la_out)

            # Explicit Fullwidth Latin via `set_mode` RPC still works
            rl = cli.call({"op": "set_mode", "sid": sid, "mode": "fullwidth_latin"})
            assert rl["mode_label"] == "Ａ", rl
            ra = cli.send_char(sid, "X")
            assert ra["commit"] == "Ｘ", ra
            cli.send_special(sid, ord("j"), ctrl=True, unicode="j")
            print("[OK] #2 z-symbols (←→…), Shift+L -> Linux, la -> ぁ, & Fullwidth Latin (Ａ) verified")

            # 6. Opt-in Dynamic Completion (#6) + HomeRow Select Keys (#8)
            cli.call(
                {
                    "op": "config",
                    "sid": sid,
                    "dynamic_completion": True,
                    "select_keys": "home_row",
                }
            )
            for ch in "Hatunemi":
                rc = cli.send_char(sid, ch)
            assert "Tab補完" in rc["aux_up"], rc
            rt = cli.send_special(sid, KEY_TAB)
            assert rt["preedit"][0]["text"].startswith("▽はつねみ") and len(rt["preedit"][0]["text"]) > len("▽はつねみ"), rt
            rh = cli.send_special(sid, KEY_SPACE)
            assert rh["candidates"][0]["label"] == "a", rh["candidates"][:2]
            expected_comp_surf = rh["candidates"][0]["surface"]
            rpick = cli.send_char(sid, "a")
            assert rpick["commit"] == expected_comp_surf, rpick
            print(f"[OK] #6 Opt-in Tab dynamic completion ({rt['preedit'][0]['text']} -> {expected_comp_surf}) + #8 HomeRow (a-l) verified")

            # 7. Recursive User-Dict Registration + X Purge (#7)
            for ch in "Suzurix":
                cli.send_char(sid, ch)
            cli.send_special(sid, KEY_SPACE)
            cli.send_special(sid, ord("r"), ctrl=True, unicode="r")
            for ch in "Boka":
                cli.send_char(sid, ch)
            cli.send_special(sid, KEY_ESCAPE)
            # Register `写真` inside recursive registration using SKK conversion!
            for ch in "Syasin":
                cli.send_char(sid, ch)
            cli.send_special(sid, KEY_SPACE)
            cli.send_special(sid, KEY_RETURN)  # commits `写真` into reg buffer
            rr_done = cli.send_special(sid, KEY_RETURN)  # finalizes registration!
            assert rr_done["commit"] == "写真", rr_done
            assert user_dict.exists() and "写真" in user_dict.read_text(encoding="utf-8")
            # Now purge it with `X`!
            for ch in "Suzurix":
                cli.send_char(sid, ch)
            cli.send_special(sid, KEY_SPACE)
            r_purge = cli.send_char(sid, "X")
            assert "削除" in r_purge["aux_up"], r_purge
            cli.send_special(sid, KEY_ESCAPE)
            cli.send_special(sid, KEY_ESCAPE)
            print("[OK] #7 Recursive registration + X user-dict purge verified")

            # 8. Standard mode: Multi-bunsetsu + F10 raw ASCII (#1) + Toolbar RPC (#11)
            cli.call({"op": "set_style", "sid": sid, "style": "standard"})
            for ch in "rust":
                cli.send_char(sid, ch)
            rf10 = cli.send_special(sid, KEY_F10)
            assert rf10["commit"] == "rust", rf10

            for ch in "syasinwotoru":
                timed(cli.send_char, sid, ch)
            r_std = timed(cli.send_special, sid, KEY_SPACE)
            pre = "".join(p["text"] for p in r_std["preedit"])
            assert pre == "写真を撮る", pre
            cli.send_special(sid, KEY_RETURN)
            print(f"[OK] #1 F10 raw ASCII + Standard multi-bunsetsu ('{pre}') verified")

            # 9. Reload dict RPC (#11) + Custom KeyMap + Fine-grained Config + ToggleLatin
            cli.call({"op": "set_style", "sid": sid, "style": "skk_hybrid"})
            keymap_file.write_text(
                "next_candidate\tSpace,Ctrl+n\nprev_candidate\tx,Ctrl+p\ncommit\tReturn,Ctrl+m\nmode_latin\t\nmode_fullwidth_latin\t\n",
                encoding="utf-8",
            )
            r_rel = cli.call({"op": "reload_dict"})
            assert r_rel["ok"], r_rel

            # Even when enable_latin_mode_switch=True, cleared keys in keymap.tsv MUST stay disabled!
            cli.call({"op": "config", "sid": sid, "enable_latin_mode_switch": True})
            r_l_clr = cli.send_char(sid, "l")
            assert r_l_clr["mode_label"] == "あ", r_l_clr
            cli.send_special(sid, KEY_ESCAPE)
            cli.call({"op": "config", "sid": sid, "enable_latin_mode_switch": False})

            cli.call(
                {
                    "op": "config",
                    "sid": sid,
                    "custom_select_chars": "1234",
                    "enable_z_symbols": False,
                }
            )
            for ch in "Toru":
                cli.send_char(sid, ch)
            rk = cli.send_special(sid, KEY_SPACE)
            assert rk["candidates"][0]["label"] == "1", rk["candidates"][:2]
            rk_n = cli.send_special(sid, ord("n"), ctrl=True, unicode="n")
            assert rk_n["cand_cursor"] == 1, rk_n
            rk_p = cli.send_special(sid, ord("p"), ctrl=True, unicode="p")
            assert rk_p["cand_cursor"] == 0, rk_p
            rk_c = cli.send_special(sid, ord("m"), ctrl=True, unicode="m")
            assert rk_c["commit"], rk_c

            # ToggleLatin RPC (Shift-tap あ ⇔ A)
            r_tl1 = cli.call({"op": "toggle_latin", "sid": sid})
            assert r_tl1["mode_label"] == "A", r_tl1
            r_tl2 = cli.call({"op": "toggle_latin", "sid": sid})
            assert r_tl2["mode_label"] == "あ", r_tl2
            print("[OK] #13 Custom keymap.tsv live reload + custom_select_chars + toggle_latin RPC verified")

            # 10. v1.1 Features: Colloquial verbs + Sokuon typos + Particles + Compound + RetroConvert + Ja->En + Gaming!
            keymap_file.write_text("", encoding="utf-8")
            cli.call({"op": "reload_dict"})
            cli.call({"op": "config", "sid": sid, "select_keys": "digits", "custom_select_chars": ""})

            for ctx, raw, expected in [
                ("間違えて配信を", "Tomettyata", "止めちゃった"),
                ("うっかり録画を", "Tomechatta", "止めちゃった"),
                ("今日はここで作業を", "Tometoku", "止めとく"),
                ("さっきスーパーに", "Ittyata", "行っちゃった"),
                ("夜遅くにコーヒーを", "Nonjata", "飲んじゃった"),
                ("美しい", "Shashinwo", "写真を"),
                ("写真を", "Torukara", "撮るから"),
                ("責任を", "Torukara", "取るから"),
                ("快適な", "Nihongonyuuryoku", "日本語入力"),
                ("モンハンで愛用している", "Tachi", "太刀"),
                ("FF14の固定で攻略する", "Reishiki", "零式"),
                ("エルデンリングの主人公の", "Asebito", "褪せ人"),
                ("ポケモン対戦で振る", "Doryokuchi", "努力値"),
                ("このゲームの独特な", "Fuinki", "雰囲気"),
                ("物理エンジンの", "Shumire-shon", "シミュレーション"),
            ]:
                cli.call({"op": "focus_in", "sid": sid, "surrounding": ctx})
                for ch in raw:
                    timed(cli.send_char, sid, ch)
                rv = timed(cli.send_special, sid, KEY_SPACE)
                vtop = [c["surface"] for c in rv["candidates"]]
                assert vtop[0] == expected, f"v1.1 '{ctx}'+▽{raw}: expected {expected}, got {vtop[:5]}"
                cli.send_special(sid, KEY_ESCAPE)
                cli.send_special(sid, KEY_ESCAPE)
                print(f"[OK] v1.1 '{ctx}'+▽{raw} -> {vtop[0]} ({rv['latency_us']} us)")

            # RetroConvert (`Ctrl+Shift+Space`)
            cli.call({"op": "focus_in", "sid": sid, "surrounding": "今日はしゃしん"})
            r_ret = cli.send_special(sid, KEY_SPACE, ctrl=True, shift=True)
            assert r_ret["delete_surrounding_chars"] == 4, r_ret
            assert r_ret["candidates"][0]["surface"] == "写真", r_ret["candidates"][:3]
            cli.send_special(sid, KEY_ESCAPE)
            cli.send_special(sid, KEY_ESCAPE)
            print("[OK] v1.1 RetroConvert (Ctrl+Shift+Space) '今日はしゃしん' -> del=4, 写真 verified")

            # Layer K katakana loanword -> English (`Tekunoroji-` + Space)
            cli.call({"op": "focus_in", "sid": sid, "surrounding": "最新の"})
            for ch in "Tekunoroji-":
                cli.send_char(sid, ch)
            rk_en = cli.send_special(sid, KEY_SPACE)
            k_surfs = [c["surface"] for c in rk_en["candidates"]]
            assert "technology" in k_surfs[:4], k_surfs[:6]
            cli.send_special(sid, KEY_ESCAPE)
            cli.send_special(sid, KEY_ESCAPE)

            # Layer M semantic Ja->En (`Gijutsu` + Ctrl+e, `Settei` + Ctrl+e)
            for raw, expected in [("Gijutsu", "technology"), ("Settei", "settings")]:
                cli.call({"op": "focus_in", "sid": sid, "surrounding": ""})
                for ch in raw:
                    cli.send_char(sid, ch)
                rm_en = cli.send_special(sid, ord("e"), ctrl=True, unicode="e")
                m_surfs = [c["surface"] for c in rm_en["candidates"]]
                assert m_surfs[0] == expected, f"{raw}+Ctrl+e: expected {expected}, got {m_surfs[:5]}"
                cli.send_special(sid, KEY_ESCAPE)
                cli.send_special(sid, KEY_ESCAPE)
            print("[OK] v1.1 Ja->En Layer-K (てくのろじー->technology) & Layer-M Ctrl+e (ぎじゅつ->technology, せってい->settings) verified")

            # 11. v1.2 Emoji & Kaomoji (auto behind JP, `かおもじ`, `/fire` abbrev, `Ctrl+Shift+E` JP & EN picker!)
            cli.call({"op": "focus_in", "sid": sid, "surrounding": "可愛い"})
            for ch in "Neko":
                cli.send_char(sid, ch)
            r_neko = cli.send_special(sid, KEY_SPACE)
            neko_surfs = [c["surface"] for c in r_neko["candidates"]]
            assert neko_surfs[0] == "猫" and "🐱" in neko_surfs and "(=^・^=)" in neko_surfs, neko_surfs[:8]
            cli.send_special(sid, KEY_ESCAPE)
            cli.send_special(sid, KEY_ESCAPE)

            cli.call({"op": "focus_in", "sid": sid, "surrounding": ""})
            for ch in "Kaomoji":
                cli.send_char(sid, ch)
            r_km = cli.send_special(sid, KEY_SPACE)
            km_surfs = [c["surface"] for c in r_km["candidates"]]
            assert "(´∀｀)" in km_surfs and "(；ω；)" in km_surfs, km_surfs[:8]
            cli.send_special(sid, KEY_ESCAPE)
            cli.send_special(sid, KEY_ESCAPE)

            for ch in "/fire":
                cli.send_char(sid, ch)
            r_fire = cli.send_special(sid, KEY_SPACE)
            assert r_fire["candidates"][0]["surface"] == "🔥", r_fire["candidates"][:4]
            cli.send_special(sid, KEY_ESCAPE)
            cli.send_special(sid, KEY_ESCAPE)

            for ch in "Egao":
                cli.send_char(sid, ch)
            r_ep = cli.send_special(sid, ord("E"), ctrl=True, shift=True, unicode="E")
            ep_surfs = [c["surface"] for c in r_ep["candidates"]]
            assert ep_surfs[0] == "😊" and "(´∀｀)" in ep_surfs, ep_surfs[:10]
            cli.send_special(sid, KEY_ESCAPE)
            cli.send_special(sid, KEY_ESCAPE)

            for ch in "Shrug":
                cli.send_char(sid, ch)
            r_shrug = cli.send_special(sid, ord("E"), ctrl=True, shift=True, unicode="E")
            sh_surfs = [c["surface"] for c in r_shrug["candidates"]]
            assert "¯\\_(ツ)_/¯" in sh_surfs and "🤷" in sh_surfs, sh_surfs[:6]
            cli.send_special(sid, KEY_ESCAPE)
            cli.send_special(sid, KEY_ESCAPE)
            print("[OK] v1.2 Emoji & Kaomoji (▽ねこ->猫+🐱+(=^・^=), ▽かおもじ, /fire->🔥, Ctrl+Shift+E) verified")

            # 12. v1.2.1 Security hardening checks (0600 perms + >64KiB DoS rejection!)
            import stat
            assert stat.S_IMODE(sock_path.stat().st_mode) == 0o600, oct(sock_path.stat().st_mode)
            assert stat.S_IMODE(history_file.stat().st_mode) == 0o600, oct(history_file.stat().st_mode)
            assert stat.S_IMODE(user_dict.stat().st_mode) == 0o600, oct(user_dict.stat().st_mode)

            bad_sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            bad_sock.settimeout(2.0)
            bad_sock.connect(str(sock_path))
            bad_sock.sendall(b"x" * (70 * 1024))
            bad_reply = bad_sock.recv(1024).decode("utf-8", errors="ignore")
            bad_sock.close()
            assert "exceeds maximum" in bad_reply, repr(bad_reply)
            assert cli.call({"op": "ping"})["ok"]
            print("[OK] v1.2.1 Security hardening (0600 socket/history/user_dict + 64KiB line cap) verified")

            assert history_file.exists()
            assert cli.call({"op": "clear_history"})["ok"]
            assert not history_file.exists()
            cli.call({"op": "focus_in", "sid": sid, "surrounding": ""})
            for ch in "Syasin":
                cli.send_char(sid, ch)
            cli.send_special(sid, KEY_SPACE)
            cli.send_special(sid, KEY_RETURN)
            saved = history_file.read_text(encoding="utf-8").splitlines()
            assert [line.split("\t")[1] for line in saved[1:]] == ["しゃしん"], saved
            print("[OK] clear_history drops the daemon's in-memory history")

            cli.close()
            latencies_us.sort()
            p50 = latencies_us[len(latencies_us) // 2]
            p99 = latencies_us[int(len(latencies_us) * 0.99)]
            print(
                f"\nALL v1.1 FEATURES + MELTYPE BILINGUAL + GAMING + JA->EN E2E TESTS PASSED! "
                f"IPC RTT: p50={p50:.1f} us, p99={p99:.1f} us ({p99/1000:.3f} ms)"
            )
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()


if __name__ == "__main__":
    main()
