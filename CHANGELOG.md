# Changelog

All notable changes to `suzuri-ime` are documented in this file.

## [1.2.0] - 2026-12-14

Added full **Emoji & Kaomoji** conversion support with zero regression on Japanese accuracy or latency.

### Highlights
- **Emoji & Kaomoji Lexicon (`emoji_v1.tsv`, 7,674 keys / 428 KB)**:
  - Compiled from official Unicode CLDR Japanese + English emoji annotations (`Unicode-3.0`, 1,923+ emojis with VS16 color presentation normalization) plus curated Japanese kaomoji & ASCII emoticons.
  - Pure-Rust O(log N) binary-search loader ([emoji.rs](crates/suzuri-skk/src/emoji.rs)), loaded automatically by `suzuri-server` (`--emoji PATH`).
- **Two Seamless Input Paths**:
  - **Automatic unobtrusive candidates in `▽` conversion** (toggleable via `EnableEmojiCandidates` in `suzuri-settings`): surfaces top 2 emojis + 1 kaomoji cleanly *after* Top-3 homophones so Japanese Top-1/Top-3 are untouched (`▽ねこ` → `猫`, `ネコ`, `根子`, `🐱`, `🐈`, `(=^・^=)`), while dedicated trigger words (`▽かおもじ`, `▽えもじ`, `▽ぴえん`) and Abbrev shortcodes (`/fire` → `🔥`, `/rocket` → `🚀`, `/shrug` → `¯\_(ツ)_/¯`) surface immediately at the top.
  - **Dedicated Emoji & Kaomoji Picker (`Action::EmojiConvert`, default `Ctrl+Shift+E`)**: works in both `▽` and `▼` on Japanese readings (`▽えがお`), English shortcodes (`▽fire`, `▽shrug`), and prefixes (`▽rock` → `🚀`), interleaving top 5 emojis + top 4 kaomoji on Page 1.
- **Data Bundle**: `suzuri-data-v1.2.0.tar.zst` (161 MiB, includes `emoji_v1.tsv` + Unicode CLDR attribution in `NOTICE`).

## [1.1.0] - 2026-12-14

Major practical usability upgrade focused on **SKK-Hybrid**, **colloquial Japanese**, **Japanese → English translation**, and **gaming vocabulary**.

### Highlights
- **Colloquial Verb Inflection Chains & Sokuon Typo Recovery (`dict.rs`)**:
  - Full implicit-okuri support for colloquial auxiliary chains (`止めちゃった`, `止めてる`, `止めとく`, `止めなきゃ`, `止めてみる`, `止めておく`, `止められなかった`, `食べられちゃった`, `行っちゃった`, `飲んじゃった`, `書いとく`, `泳いじゃった`, `見ちゃった`, etc.).
  - Automatic sokuon typo recovery when an exact reading has no dictionary hit (`とめっちゃた` → `止めちゃった`, `たべっちゃた` → `食べちゃった`, `いっちゃた` → `行っちゃった`, `のんじゃた` → `飲んじゃった`), with zero latency overhead on normal readings.
- **SKK-Hybrid OOV Rescue & Post-hoc Retroactive Conversion (`state.rs`)**:
  - Automatic trailing particle/auxiliary stripping (`▽しゃしんを` → `写真を`, `▽とるから` → `撮るから`/`取るから`).
  - Automatic 2–4 segment compound fallback (`▽にほんごにゅうりょく` → `日本語入力`).
  - **`Action::RetroConvert` (default `Ctrl+Shift+Space`)**: recovers when Shift was forgotten and hiragana was committed directly (`今日はしゃしん` → deletes 4 chars & converts to `写真`; `ここでとめっちゃた` → deletes 6 chars & converts to `止めちゃった`).
- **Japanese Reading → English Translation (`ja_en_v1.tsv`, 41,793 readings from JMdict CC BY-SA 4.0 + curated tech/gaming)**:
  - **Layer K (Katakana loanwords)**: automatically surfaces English equivalents cleanly inside `▽` candidates (`▽てくのろじー` → `テクノロジー`, `technology`, `Technology`).
  - **Layer M (`Action::JaToEnConvert`, default `Ctrl+e`)**: on-demand semantic Japanese → English translation in `▽`/`▼` without polluting normal Japanese Top-1 (`▽ぎじゅつ` + `Ctrl+e` → `technology`, `technique`, `engineering`; `▽せってい` + `Ctrl+e` → `settings`, `config`).
- **Gaming Dictionary, Collocations & `v11` Neural Reranker (`skk_reranker_v11.szsk`)**:
  - Added `merged_v9_games.szdk` (1,817,373 entries including curated gaming titles/mechanics/abbreviations + common reading variants `ふいんき` → `雰囲気`, `しゅみれーしょん` → `シミュレーション`, `たいく` → `体育`, `げいいん` → `原因`) and `colloc_v5.szcl` (5,879,832 pairs).
  - Jointly trained `skk_reranker_v11.szsk` (`SZSK0009`) on 4M Japanese SKK + 250k 3B LLM teacher + bilingual + gaming/colloquial shards:
    - **AJIMEE-SKK Test (748)**: **Top-1 90.37%** (up from 90.24%), MRR **0.9449**, **p99 0.173 ms**
    - **Bilingual Collision (170)**: **Top-1 95.29%** (up from 92.94%), Top-3 **98.82%**, **p99 0.155 ms**
    - **Broad Subculture (100)**: **Top-1 98.00%** (up from 97.00%), **p99 0.059 ms**
    - **Games & Colloquial v1 (126 held-out)**: **Top-1 98.41%** (Colloquial **100%**, Sokuon Typo **100%**, Reading Variants **100%**, Gaming **97.75%**), **p99 0.132 ms**
- **Streamlined SKK-Hybrid UI**:
  - Focused `suzuri-settings` and the Fcitx5 tray menu cleanly on SKK-Hybrid (removing `Standard` mode clutter from primary UI while keeping protocol backwards-compatibility).
  - Prebuilt data archive `suzuri-data-v1.1.0.tar.zst` (161 MiB).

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
