# Changelog

All notable changes to `suzuri-ime` are documented in this file.

## [1.0.0] - 2026-12-13

First stable release of **suzuri-ime** — ultra-low-latency Pure-Rust SKK-hybrid & Standard Japanese IME for Fcitx5.

### Highlights
- **Official Sealed Benchmark (`ajimee_skk_test.jsonl`, 748 items)**: **Top-1 90.24%** (in-Oracle **90.48%**), **Top-3 98.80%**, **MRR 0.9439**, **p99 0.194 ms** (p50 **39.1 μs**, single-threaded CPU AVX2+FMA).
- **Unified Bilingual Neural Reranker (`v10` / `SZSK0009`)**:
  - 52-dimensional FiLM-gated 8-slot residual reranker jointly scoring Japanese and English candidates in the same score space.
  - **Bilingual Collision Benchmark (170 held-out items)**: **Top-1 92.94%**, **Top-3 97.06%**, **p99 0.083 ms** (`broken_romaji_en` 100%, `collision_en_wins` 100%, `typo_en` 100%).
  - **50,295-word English frequency lexicon + 535 canonical tech/brand casings** (`english_v1.tsv`) with **O(log N) Tab prefix completion** and **sub-10 μs Damerau-Levenshtein ≤ 1 SymSpell typo correction**.
- **Two Runtime-Switchable Input Styles**:
  - **SKK Hybrid (`SkkHybrid`)**: implicit-okuri whole-word contextual conversion, Meltype-style seamless English/Japanese Shift (`▽`) conversion, classic explicit SKK okuri, Sticky Shift, dynamic date/time & numeric `#` conversion, `z`-symbols, recursive user-dictionary registration (`Ctrl+r`) & purge (`X`), and commit Undo (`Ctrl+Backspace`).
  - **Standard IME (`Standard`)**: automatic multi-bunsetsu segmentation, real-time trailing-segment re-ranking, and segment resizing (`Shift+Left`/`Right`).
- **Fine-Grained Customization & 27-Action KeyMap**:
  - Native **Qt6 7-tab settings GUI (`suzuri-settings`)** with interactive Key Capture dialog, SKK/Emacs/Mozc presets, custom candidate selection characters, user dictionary editor, custom romaji editor, history manager, and live conversion tester.
  - Bidirectional single Shift-tap toggle (`suzuri ⇔ keyboard-jp`, `あ ⇔ A`, or `SKK ⇔ Standard`) with left/right Shift selection.
  - Halfwidth/fullwidth Latin switch keys disabled by default (`EnableLatinModeSwitch = false`) so `Shift+L` (`Linux`/`LINE`/`LLM`) and `la`/`ltu` work cleanly with bilingual Shift conversion.
- **Zero-Dependency Pure-Rust Daemon + NixOS Flake**:
  - `suzuri-server` builds 100% offline with zero external Rust crates; boots in ~300 ms with ~50 μs p50 Unix socket IPC RTT.
  - Ready-to-use `nixosModules.suzuri` automatically fetches `suzuri-data-v1.0.0.tar.zst` (177 MiB) from GitHub Releases.
