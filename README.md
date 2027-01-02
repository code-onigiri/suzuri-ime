# suzuri-ime（硯 IME）

> **超低遅延ニューラル文脈かな漢字変換エンジン `suzuri-skk` を搭載した、SKK 派生ハイブリッド＋日英シームレス変換対応の Fcitx5 日本語インプットメソッド**

[![Homepage](https://img.shields.io/badge/Homepage-suzuri--ime-e04838.svg)](https://code-onigiri.github.io/suzuri-ime/)
[![CI](https://github.com/code-onigiri/suzuri-ime/actions/workflows/ci.yml/badge.svg)](https://github.com/code-onigiri/suzuri-ime/actions/workflows/ci.yml)
[![Release](https://img.shields.io/badge/Release-v1.2.0-brightgreen.svg)](https://github.com/code-onigiri/suzuri-ime/releases/tag/v1.2.0)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust: Zero Dependencies](https://img.shields.io/badge/Rust-zero%20external%20crates-orange.svg)](#アーキテクチャ)
[![NixOS Flake](https://img.shields.io/badge/NixOS-Flake%20%26%20Module-5277C3.svg)](#方法-1-nixos-flakenixosmodulessuzuri推奨)

**suzuri-ime** は、SKK の「変換区間を明示するストレスフリーさ」と、送り仮名・口語語尾・末尾助詞・連文節まで左文脈から一発変換できる快適さ、さらに **Meltype 風の日英シームレス変換** と **和英変換（`Ctrl+e`）** を 1 つに統合した Linux (Wayland / X11) 向け Fcitx5 IME です。

| 項目 | 仕様・実測値（v1.2.0） |
| --- | --- |
| **推論レイテンシ** | p99 **≤ 0.173 ms**（AJIMEE-SKK Test p50 **46.6 μs**・日英衝突 p99 **0.155 ms**・ゲーム/口語 p99 **0.132 ms**） |
| **IPC 往復遅延 (RTT)** | p50 **21.2 μs**（かな直接入力 `a`→`あ`）/ **36.7 μs**（E2E 変換込み） |
| **変換精度（Top-1）** | **AJIMEE-SKK Test 90.37%** / **ゲーム・口語 98.41%**（口語・促音タイポ 100%） / **サブカル 98.00%** / **日英衝突 95.29%** |
| **収録辞書規模** | 日本語 **1,817,373 語** (`.szdk`) ＋ **英語 50,295 語** ＋ **和英 41,793 読み** ＋ **絵文字・顔文字 7,674 キー** ＋ **588.0 万共起** |
| **デーモン起動時間** | 約 **350–400 ms**（常駐 1 回のみ、外部 Rust クレート依存ゼロ） |
| **設定 GUI** | ネイティブ **Qt6 アプリ (`suzuri-settings`)**（7 タブ・キーキャプチャ・ライブ反映） |

---

## 目次

- [主な特徴](#主な特徴)
- [アーキテクチャ](#アーキテクチャ)
- [インストール・導入方法](#インストール導入方法)
- [使い方・2 つの入力モード](#使い方2-つの入力モード)
- [設定 GUI と詳細カスタマイズ](#設定-gui-と詳細カスタマイズ)
- [全 27 アクション・カスタムキーマップ (`keymap.tsv`)](#全-27-アクションカスタムキーマップ-keymaptsv)
- [設定・データファイル一覧](#設定データファイル一覧)
- [開発・テスト・CLI オプション](#開発テストcli-オプション)
- [同梱データ（`suzuri-data`）](#同梱データsuzuri-data)
- [ベンチマーク結果（v1.1.0 公式計測）](#ベンチマーク結果v110-公式計測)
- [関連プロジェクト・ライセンス](#関連プロジェクトライセンス)

---

## 主な特徴

- **SKK 派生ハイブリッド特化＋口語・後付け変換・和英変換（v1.1.0）**
  - **送りなし一括変換＋口語語尾＆促音タイポ救済**: `▽とる` → `撮る`/`取る` に加え、`▽とめちゃった`・`▽とめっちゃた` → `止めちゃった`、`▽とめとく` → `止めとく`、`▽いっちゃた` → `行っちゃった` まで自然に変換。
  - **末尾助詞ストリップ＆連文節補完**: 辞書にない複合語でも `▽しゃしんを` → `写真を`、`▽にほんごにゅうりょく` → `日本語入力` へ自動フォールバック。
  - **Shift 押し忘れの後付け変換 (`Ctrl+Shift+Space`)**: そのまま確定してしまったひらがな（例: `今日はしゃしん`）の直前で押すと、直前の読みだけを消して即座に文脈変換（`写真`）に入ります。
  - **日本語読み → 英語変換 (`ja_en_v1.tsv`)**: `▽てくのろじー` で `テクノロジー` と一緒に `technology` が候補に出るほか、`▽ぎじゅつ` + `Ctrl+e` で `technology` / `technique` へ直接和英変換できます。
  - **絵文字・顔文字変換 (`emoji_v1.tsv`, 7,674 キー)**: 通常変換で上位同音語を邪魔せずに `▽ねこ` → `猫 … 🐱 🐈 (=^・^=)`、`▽かおもじ` → `(´∀｀)` `(；ω；)`、`/fire` → `🔥` を提示。`Ctrl+Shift+E` で日本語読み・英語ショートコード・前方一致による絵文字・顔文字専用ピッカーへ即切替できます。
- **Meltype 風の日英シームレス変換（`▽` モード限定・v10 統一 NN リランカー）**
  - 日本語候補と英語候補（50,295 語の頻度付き英語辞書＋535 語の技術・ブランド正規表記）を **`SZSK0009` (v10) ニューラルリランカーで同一スコア空間に統一評価**。
  - `「試合は完全に」+Make → 負け` vs `「Makefileを実行する」+Make → make`、`「深い」+Ai → 愛` vs `「生成」+Ai → AI`、`「日本」+Go → 語` vs `「並行処理が得意な」+Go → Go` のような日英衝突語を左文脈から自動判別します。
  - **SymSpell 1-Edit タイポ補正（< 10 μs）**: `Gihub` → `GitHub`、`Typscript` → `TypeScript`、`Pytohn` → `Python`、`Recieve` → `receive`、`Funciton` → `function` を自動補正。
  - **英語 `Tab` 前方一致補完**: `EnableDynamicCompletion` 有効時は `▽Typesc` + `Tab` → `▽TypeScript` のように日本語・英語ともに前方一致補完に対応。
- **Shift 単押しによる柔軟な切替（`ShiftTapAction`）**
  - `suzuri ⇔ keyboard-jp` の**双方向トグル**（Fcitx5 グローバルキー監視・他 IM とは非干渉）、`あ ⇔ A` 切替、`SKK ⇔ 通常` 切替を、両 Shift / 左 Shift のみ / 右 Shift のみで設定できます。
- **全 27 アクション完全カスタムキーマップ**
  - `~/.config/suzuri-ime/keymap.tsv` および `suzuri-settings` の**キーキャプチャダイアログ**により、すべてのキーバインドを複数キー割り当て・無効化含めて自在に変更可能（SKK / Emacs / Mozc プリセット内蔵）。候補選択キーも任意の文字列（`123456789`、`asdfjkl`、`aoeuidhtn` 等）で指定できます。
- **オンライン学習・確定 Undo・再帰ユーザー辞書登録**
  - MRU（直近確定語）と文脈付き訂正記憶を `~/.local/share/suzuri-ime/history.tsv` に永続化（プライバシーモードで学習 OFF も可能）。
  - `Ctrl+Backspace` / `Ctrl+/` で直前の確定を取り消して再変換でき、誤学習も自動で巻き戻されます。
  - `Ctrl+r` で変換しながら単語を登録できる再帰的ユーザー辞書登録、`X` でユーザー辞書エントリの即時削除（パージ）に対応。

---

## アーキテクチャ

```text
[アプリ (Wayland / X11)]
        │
        ▼
[Fcitx5 5.1+ & fcitx5-suzuri.so (C++20 薄型フロントエンド)]
        │  Unix Domain Socket ($XDG_RUNTIME_DIR/suzuri-ime.sock)
        │  JSON-lines IPC (p50 ~50–80 μs RTT)
        ▼
[suzuri-server (Pure-Rust 常駐デーモン・外部クレート依存ゼロ)]
  ├── suzuri-ime-core  : ローマ字(標準/AZIK/カスタム)・文節分割・2モード状態機械・
  │                      日英Meltype候補・動的日付/数値・KeyMap・ユーザー辞書
  └── suzuri-skk       : 181.7万語 .szdk + 587.7万共起 + Ruri-v3意味ベクトル + v9 NN
        ▲
        │  ライブ設定反映 / 辞書・キーマップ再読込 / 試し打ち RPC
[suzuri-settings (Qt6 ネイティブ設定 GUI)]
```

### ディレクトリ構成

| パス | 役割 |
| --- | --- |
| `crates/suzuri-skk` | 超低遅延ニューラル文脈かな漢字変換エンジン（Pure Rust / AVX2 SIMD） |
| `crates/suzuri-ime-core` | 入力状態機械・ローマ字・文節分割・日英候補・動的変換・カスタムキーマップ |
| `crates/suzuri-server` | Unix ソケット常駐デーモン (`suzuri-server`) および CLI シミュレータ (`suzuri_sim`) |
| `fcitx5-suzuri` | Fcitx5 5.x アドオン (`fcitx5-suzuri.so`)・グローバル Shift タップ監視・ツールバーメニュー |
| `suzuri-settings` | Qt6 7 タブ設定 GUI (`suzuri-settings`)＋デスクトップエントリ |
| `nix/module.nix` | NixOS モジュール (`nixosModules.suzuri`) |
| `scripts/` | E2E テスト (`test_e2e_daemon.py`)・ライブ試用スクリプト (`try_live_fcitx5.sh`) |

---

## インストール・導入方法

### 方法 1: NixOS Flake（`nixosModules.suzuri`・推奨）

辞書・ニューラルモデル一式（`suzuri-data`、約 161 MiB）は GitHub Releases (`v1.2.0`) から自動取得されるため、手動配置は不要です。`services.hazkey` など他の Fcitx5 IME ともそのまま並存できます。

1. `flake.nix` の `inputs` に追加:

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    suzuri-ime = {
      url = "github:code-onigiri/suzuri-ime";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };
}
```

2. NixOS モジュールを有効化（例: `modules/japanese.nix`）:

```nix
{ inputs, ... }:
{
  imports = [
    inputs.suzuri-ime.nixosModules.suzuri
  ];

  i18n.inputMethod = {
    enable = true;
    type = "fcitx5";
    fcitx5.waylandFrontend = true;
  };

  services.suzuri = {
    enable = true;
    defaultStyle = "skk_hybrid"; # "skk_hybrid" または "standard"
    enableSettings = true;       # Qt6 設定アプリ `suzuri-settings` を同時導入
  };
}
```

3. ビルド・適用後、Fcitx5 に「Suzuri」を追加:

```bash
sudo nixos-rebuild switch --flake .#<host>
fcitx5 -r -d
fcitx5-configtool   # 入力メソッド一覧に「Suzuri」を追加
```

#### `services.suzuri` モジュールオプション一覧

| オプション | 型 | デフォルト | 説明 |
| --- | --- | --- | --- |
| `services.suzuri.enable` | `bool` | `false` | `suzuri-server` ユーザーサービスと Fcitx5 アドオンを有効化 |
| `services.suzuri.defaultStyle` | `"skk_hybrid" \| "standard"` | `"skk_hybrid"` | デーモン起動時の既定入力スタイル（実行時に切替可能） |
| `services.suzuri.enableSettings` | `bool` | `true` | Qt6 設定アプリ `suzuri-settings` をシステムへ導入 |
| `services.suzuri.enableFcitx5Addon` | `bool` | `true` | `i18n.inputMethod.fcitx5.addons` へ自動登録 |
| `services.suzuri.dataDir` | `null \| str` | `null` | カスタム辞書ディレクトリの上書き（`null` 時は `dataPackage` を自動使用） |
| `services.suzuri.package` | `package` | `packages.suzuri-server` | デーモンパッケージ |
| `services.suzuri.addonPackage` | `package` | `packages.fcitx5-suzuri` | Fcitx5 アドオンパッケージ |
| `services.suzuri.settingsPackage` | `package` | `packages.suzuri-settings` | Qt6 設定 GUI パッケージ |
| `services.suzuri.dataPackage` | `package` | `packages.suzuri-data` | 辞書・モデルデータパッケージ |

---

### 方法 2: 今すぐライブ試用（`nixos-rebuild` 不要）

```bash
git clone https://github.com/code-onigiri/suzuri-ime.git
cd suzuri-ime
./scripts/try_live_fcitx5.sh
fcitx5-configtool   # 「Suzuri」を追加して利用開始
```

---

### 方法 3: 非 NixOS Linux（ソースビルド）

必要な依存: `rustc` / `cargo`（1.75+）、`cmake`、`pkg-config`、C++20 コンパイラ、`fcitx5` 開発ヘッダ、`qt6-base` / `qt6-wayland`（`suzuri-settings` 用）、`zstd`。

```bash
# 1. 辞書・モデルデータ（約 177 MB）を取得
mkdir -p ~/.local/share/suzuri-ime
curl -L https://github.com/code-onigiri/suzuri-ime/releases/download/v1.2.0/suzuri-data-v1.2.0.tar.zst \
  | tar --zstd -xf - -C ~/.local/share/suzuri-ime

# 2. Pure-Rust デーモン＆シミュレータをビルド（外部クレート依存なし）
RUSTFLAGS="-C target-cpu=native" cargo build --release
sudo install -Dm755 target/release/suzuri-server /usr/local/bin/suzuri-server
sudo install -Dm755 target/release/suzuri_sim /usr/local/bin/suzuri_sim

# 3. Fcitx5 アドオンをビルド＆インストール
cmake -S fcitx5-suzuri -B fcitx5-suzuri/build -DCMAKE_INSTALL_PREFIX=/usr
cmake --build fcitx5-suzuri/build -j
sudo cmake --install fcitx5-suzuri/build

# 4. Qt6 設定アプリをビルド＆インストール（任意）
cmake -S suzuri-settings -B suzuri-settings/build -DCMAKE_INSTALL_PREFIX=/usr
cmake --build suzuri-settings/build -j
sudo cmake --install suzuri-settings/build
```

---

## 使い方・2 つの入力モード

### 1. SKK 派生ハイブリッド（`SkkHybrid`・ステータス表示: `あ` / `ア` / `A` / `Ａ`）

- **送りなし一括変換（基本）**: `Shift+英字` または `;`（Sticky Shift）で `▽` を開始し、送り仮名も含めてそのまま `Space`。
  - 例: `美しい写真を` + `Toru` (`▽とる`) + `Space` → **`撮る`**
  - 例: `すべての責任を` + `Toru` (`▽とる`) + `Space` → **`取る`**
- **Meltype 風の日英シームレス変換（`▽` 限定・既定 ON）**:
  - `Shift+G` `oogle` + `Space` → **`Google`**（2 番目 `google`）
  - `Shift+T` `ypeScript` + `Space` → **`TypeScript`**
  - `Shift+V` `s` + `Space` → **`VS`**（`▽Vs` のように途中の英字を落とさず保持）
  - `;hello` + `Space` → **`hello`**（先頭小文字の入力意図も維持）
- **明示 SKK 送り（併用可能）**: 語幹の途中で再度 `Shift+英字` / `;` を押すと `▽と*る` として明示送り変換。
- **動的日付・数値変換**:
  - `Kyou` (`▽きょう`) / `Asita` (`▽あした`) / `Ima` (`▽いま`) / `Nitizi` (`▽にちじ`) → JST の日付・時刻候補を生成。
  - `;2026nenn` (`▽2026ねん`) + `Space` → `2026年` / `二〇二六年` / `２０２６年` など。
- **`z` プレフィックス記号**: `zh`→`←`、`zj`→`↓`、`zk`→`↑`、`zl`→`→`、`z.`→`…`、`z,`→`‥`、`z-`→`〜`、`z/`→`・`、`z[`→`『`、`z]`→`』`。

### 2. 通常 IME 風（`Standard`・ステータス表示: `あ[常]`）

- シフトなしでそのまま未確定文字列を入力し、`Space` で変換します。
- 単一語はそのまま 1 文節変換、長文（例: `syasinwotoru`）は自動文節分割（`写真` | `を` | `撮る`）されます。
- `←` / `→` で文節移動、`Shift+←` / `Shift+→` で文節境界を 1 文字ずつ伸縮して再変換でき、左文節の候補を変えると後続文節もリアルタイムに再リランクされます。

### デフォルトキーバインド一覧

> 以下のキーはすべて [`keymap.tsv`](#全-27-アクションカスタムキーマップ-keymaptsv) または `suzuri-settings` から自由に変更できます。

| 操作 | デフォルトキー | 対象モード / 備考 |
| --- | --- | --- |
| 入力スタイル切替（SKK ⇔ 通常） | `Ctrl+Shift+M` | 共通 |
| ひらがなモードへ復帰 | `Ctrl+j`, `Henkan`, `Hiragana_Katakana` | 共通 |
| かな ⇔ カタカナ切替（`▽` 中はカナ確定） | `q` | SKK |
| 半角英数 (`A`) / 全角英数 (`Ａ`) | 既定 OFF（基本タブで ON 可：`Eisu_toggle` 等） | 日英変換 (`Shift+L` 等) と干渉しない既定 |
| Abbrev モード（`/ai` → `AI`） | `/` | SKK |
| Sticky Shift（`▽` 開始 / 明示送り） | `;` | SKK（2 回押しで `;` 入力） |
| 変換開始 | `Space`, `Henkan` | 共通 |
| 次候補 / 前候補 | `Space`, `Down`, `Tab`, `Henkan` / `Up`, `Shift+Tab`, `x` | 共通 |
| 次ページ / 前ページ | `Page_Down` / `Page_Up` | 共通 |
| ページ内候補の即確定 | `1`〜`9`（設定で `a s d f j k l` や任意文字列に変更可） | 共通 |
| 確定 | `Return`, `Ctrl+j` | SKK は次文字入力で自動確定も可 |
| キャンセル | `Escape`, `Ctrl+g` | 共通 |
| 確定直後の取り消し＆再変換（Undo） | `Ctrl+Backspace`, `Ctrl+/` | 誤学習の訂正記憶も自動取消 |
| 再帰的ユーザー辞書登録 / 辞書から削除 | `Ctrl+r` / `X`（変換中） | 共通 |
| 前方一致の動的補完（オプトイン） | `Tab`（`▽` 入力中） | `EnableDynamicCompletion=True` 時 |
| 文節移動 / 文節伸縮 | `Left` / `Right`・`Shift+Left` / `Shift+Right` | 通常 IME 変換中 |
| 未確定カーソル移動・削除 | `Left`, `Right`, `Home`, `End`, `Delete` | 未確定入力中 |
| 文字種変換（ひら/カナ/半カナ/全英/半英） | `F6` / `F7` / `F8` / `F9` / `F10` | `F9`/`F10` は元の英字綴りを復元 |

---

## 設定 GUI と詳細カスタマイズ

ネイティブ Qt6 アプリ **`suzuri-settings`** から、すべての設定変更・キー割り当て・ユーザー辞書編集・カスタムローマ字編集・履歴確認・ライブ試し打ちを完結できます。

### 起動方法
- アプリランチャーから **「Suzuri IME 設定」** を起動
- Fcitx5 ツールバーの Suzuri メニュー → **「設定画面を開く (suzuri-settings)」**
- ターミナルから `suzuri-settings` を実行

### 7 タブ構成

1. **基本・トリガー**: 入力スタイル、起動時初期モード、フォーカス切替時のモード自動リセット、**Shift 単押し動作**（`suzuri ⇔ keyboard-jp` / `あ ⇔ A` / `SKK ⇔ 通常`・左右 Shift 指定）、`Shift+英字` の動作（変換開始 / 直接英字 / 英数トグル）、Sticky Shift、暗黙/明示送り個別設定、SKK 自動確定、Enter 改行透過、末尾 Space 登録遷移
2. **キー設定**: 全 27 アクション一覧表、**キーキャプチャダイアログ**（実際にキーを押して置換/追加）、**SKK / Emacs / Mozc プリセット**、候補選択キー方式 (`Digits` / `HomeRow` / 任意文字列 `CustomSelectChars`)
3. **日英・記号・補完**: Meltype 日英変換 ON/OFF、大文字小文字ポリシー（入力維持 / 小文字優先 / 先頭大文字優先）、未知語英語フォールバック、動的日付/数値変換、**【オプトイン】`Tab` 前方一致補完**、ローマ字プリセット（標準 / **【オプトイン】AZIK**）、句読点スタイル（`、。` / `，．` 等）、`z` 記号 ON/OFF
4. **表示・学習・接続**: 1 ページ候補数（1〜9）、候補リスト並び方向（縦 / 横）、辞書注釈表示、▽/▼ マーカー表示、オンライン学習 ON/OFF（プライバシーモード）、MRU 重み・訂正記憶重みの微調整、デーモン自動起動設定
5. **ユーザー辞書**: `~/.local/share/suzuri-ime/user_dict.utf8.skk` の検索・追加・削除・即時再読込
6. **カスタムローマ字**: `~/.config/suzuri-ime/romaji.tsv` の編集・即時再読込
7. **履歴・テスト**: 学習履歴 (`history.tsv`) の閲覧・消去、および稼働中 `suzuri-server` へのライブ試し打ち（左文脈・読み・所要 μs・候補一覧の確認）

### 入力デバッグログ（既定 OFF）

変換の問題を調べるときは、「表示・学習・接続」タブで入力デバッグログを有効にして保存します。キー・変換候補・確定文字列・カーソル直前の最大 16 文字などを端末内に記録します。パスワード・機密欄は対象外ですが、ほかの欄の個人情報は記録されうるため、ログや集計結果をそのまま共有しないでください。

保存先は `$SUZURI_DEBUG_LOG_PATH`、未設定の場合は `$XDG_STATE_HOME/suzuri-ime/debug-input.jsonl`（`XDG_STATE_HOME` 未設定時は `~/.local/state/suzuri-ime/debug-input.jsonl`）です。ファイルの権限は `0600`、各ファイルは最大 5 MiB で、過去 3 世代まで保持します。調査後はチェックを外して保存し、同じタブからログを削除できます。

`suzuri-server review-log` は既定のログを古い世代から読み、上位以外の候補の選択・確定、取り消し後の再変換、キャンセル、候補なしの変換を集計します。別の保存先を使った場合はパスを古い順に指定してください。`--last N` で直近の注目イベント数（既定 20）、`--json` で JSON 出力を指定できます。

---

## 全 27 アクション・カスタムキーマップ (`keymap.tsv`)

`~/.config/suzuri-ime/keymap.tsv` に `アクション名<TAB>キー1,キー2,...` 形式で記述することで、すべてのキーバインドを上書きできます（右辺を空にするとそのアクションを無効化できます）。`suzuri-settings` の「キー設定」タブから GUI で編集・保存すると即座に `suzuri-server` へ反映されます。

### 記述例

```tsv
# ~/.config/suzuri-ime/keymap.tsv
# 形式: action_name<TAB>Key1,Key2,...
next_candidate	Space,Down,Tab,Ctrl+n
prev_candidate	Up,Shift+Tab,x,Ctrl+p
commit	Return,Ctrl+j,Ctrl+m
cancel	Escape,Ctrl+g
undo_commit	Ctrl+Backspace,Ctrl+/
```

### 指定できるキー表記
- **修飾キー**: `Ctrl+`, `Shift+`, `Alt+`（組み合わせ可: 例 `Ctrl+Shift+M`）
- **特殊キー**: `Space`, `Return` (`Enter`), `Escape` (`Esc`), `Tab`, `Shift+Tab` (`ISO_Left_Tab`), `Backspace`, `Delete`, `Left`, `Right`, `Up`, `Down`, `Home`, `End`, `Page_Up`, `Page_Down`, `F1`〜`F12`, `Henkan`, `Muhenkan`, `Hiragana_Katakana`, `Eisu_toggle`, `Zenkaku_Hankaku`
- **文字キー**: 1 文字そのまま（大文字・小文字を区別: 例 `x` と `X`、`l` と `L`、`;`、`/`）

### 全 27 アクション ID 一覧

| アクション ID | 機能 | デフォルト |
| --- | --- | --- |
| `toggle_style` | 入力スタイル切替（SKK ⇔ 通常） | `Ctrl+Shift+M` |
| `to_hiragana_mode` | ひらがなモード復帰 | `Ctrl+j,Henkan,Hiragana_Katakana` |
| `toggle_katakana` | かな ⇔ カタカナ切替 | `q` |
| `mode_latin` | 半角英数モード (`A`)（基本タブ ON 時） | `Eisu_toggle` |
| `mode_fullwidth_latin` | 全角英数モード (`Ａ`)（基本タブ ON 時） | *(既定無効)* |
| `start_abbrev` | Abbrev モード開始 | `/` |
| `sticky_shift` | Sticky Shift（`▽` 開始 / 送り） | `;` |
| `convert` | 変換開始 | `Space,Henkan` |
| `next_candidate` | 次候補 | `Space,Down,Tab,Henkan` |
| `prev_candidate` | 前候補 | `Up,Shift+Tab,x` |
| `next_page` | 次ページ | `Page_Down` |
| `prev_page` | 前ページ | `Page_Up` |
| `commit` | 確定 | `Return,Ctrl+j` |
| `cancel` | キャンセル | `Escape,Ctrl+g` |
| `undo_commit` | 直前の確定を取り消して再変換 | `Ctrl+Backspace,Ctrl+/` |
| `register_word` | 再帰的ユーザー辞書登録 | `Ctrl+r` |
| `purge_word` | ユーザー辞書から選択候補を削除 | `X` |
| `dynamic_complete` | 前方一致の動的補完 | `Tab` |
| `shrink_segment` | 文節を 1 文字縮める（通常 IME） | `Shift+Left` |
| `grow_segment` | 文節を 1 文字伸ばす（通常 IME） | `Shift+Right` |
| `prev_segment` | 前の文節へ移動（通常 IME） | `Left` |
| `next_segment` | 次の文節へ移動（通常 IME） | `Right` |
| `fn_hiragana` | ひらがな変換して確定 | `F6` |
| `fn_katakana` | カタカナ変換して確定 | `F7` |
| `fn_halfwidth_kata` | 半角カナ変換して確定 | `F8` |
| `fn_fullwidth_ascii` | 全角英数（元ローマ字）確定 | `F9` |
| `fn_halfwidth_ascii` | 半角英数（元ローマ字）確定 | `F10` |

---

## 設定・データファイル一覧

| ファイルパス | 用途 |
| --- | --- |
| `~/.config/fcitx5/conf/suzuri.conf` | Fcitx5 アドオン設定（`suzuri-settings` / `fcitx5-configtool` と共有） |
| `~/.config/suzuri-ime/keymap.tsv` | 全 27 アクションのカスタムキーマップ |
| `~/.config/suzuri-ime/romaji.tsv` | カスタムローマ字ルール（`ローマ字<TAB>出力` 形式） |
| `~/.local/share/suzuri-ime/user_dict.utf8.skk` | ユーザー辞書（SKK 形式 UTF-8） |
| `~/.local/share/suzuri-ime/history.tsv` | MRU・文脈付き訂正記憶の永続化データ |
| `$XDG_RUNTIME_DIR/suzuri-ime.sock` | `suzuri-server` の Unix ドメインソケット（パーミッション `0600`） |

---

## 開発・テスト・CLI オプション

### テストとローカルビルド

```bash
# 1. Rust ワークスペース全体の単体テスト（全 18 テスト）
RUSTFLAGS="-C target-cpu=native" cargo test --release --workspace

# 2. リリースビルド
RUSTFLAGS="-C target-cpu=native" cargo build --release

# 3. 稼働デーモンに対する総合 E2E テスト（全機能・keymap ライブ再読込・RTT 計測）
python3 scripts/test_e2e_daemon.py

# 4. 対話 CLI シミュレータ
./target/release/suzuri_sim             # SKK 派生ハイブリッド
./target/release/suzuri_sim --standard  # 通常 IME モード

# 5. Nix Flake 各パッケージの個別ビルド
nix build .#suzuri-server
nix build .#fcitx5-suzuri
nix build .#suzuri-settings
nix build .#suzuri-data
```

### `suzuri-server` CLI オプション

```text
suzuri-server
  [--socket PATH]         Unix ソケットパス（既定: $SUZURI_IME_SOCKET または $XDG_RUNTIME_DIR/suzuri-ime.sock）
  [--data-dir DIR]        辞書・モデル探索ルート（既定: $SUZURI_DATA_DIR / ~/.local/share/suzuri-ime 等）
  [--dict PATH]           SKK 辞書（.szdk / .utf8.skk）の明示指定
  [--model PATH]          ニューラルリランカーモデル（.szsk）の明示指定
  [--freq PATH]           N-gram 頻度表（.szng）の明示指定
  [--colloc PATH]         共起テーブル（.szcl）の明示指定
  [--sem PATH]            Ruri-v3 意味ベクトル表（.szsm）の明示指定
  [--english PATH]        英語頻度辞書・技術表記テーブル（english_v1.tsv）の明示指定
  [--user-dict PATH]      ユーザー辞書パス（既定: ~/.local/share/suzuri-ime/user_dict.utf8.skk）
  [--history PATH]        学習履歴パス（既定: ~/.local/share/suzuri-ime/history.tsv）
  [--romaji-tsv PATH]     カスタムローマ字パス（既定: ~/.config/suzuri-ime/romaji.tsv）
  [--keymap-tsv PATH]     カスタムキーマップパス（既定: ~/.config/suzuri-ime/keymap.tsv）
  [--style skk_hybrid|standard]  初期入力スタイル（既定: skk_hybrid）
  [--debug-log]           起動時に入力デバッグログを有効化（SUZURI_DEBUG_LOG=1 でも可）
  [--debug-log-path PATH] 入力デバッグログの保存先を指定（既定: 上記参照）
```

---

## 同梱データ（`suzuri-data`）

GitHub Releases ([v1.2.0](https://github.com/code-onigiri/suzuri-ime/releases/tag/v1.2.0)) で配布している `suzuri-data-v1.2.0.tar.zst`（約 161 MiB）には以下が同梱されています（データ出典・ライセンス一覧は [NOTICE](NOTICE) を参照）。

| ファイル | 内容 |
| --- | --- |
| `merged_v9_games.szdk` | **1,817,373 語**の高速バイナリ SKK 辞書（現代語・ゲーム用語・慣用読み・サブカル/ボカロ難読語強化版） |
| `english_v1.tsv` | **50,295 語**の頻度付き英語辞書＋**535 語**の正規技術・ブランド表記（前方補完＆1-Edit タイポ補正用） |
| `ja_en_v1.tsv` | **41,793 読み**の和英辞書（カタカナ外来語→英語自動候補 ＋ `Ctrl+e` 意味和英変換、JMdict CC BY-SA 4.0 由来） |
| `emoji_v1.tsv` | **7,674 キー**の絵文字・顔文字辞書（Unicode CLDR 日本語/英語ショートコード＋厳選顔文字、`Ctrl+Shift+E` ピッカー対応） |
| `colloc_v5.szcl` | **588.0 万ペア**の文脈共起テーブル（日英バイリンガル＋ゲーム文脈共起強化版） |
| `skk_reranker_v11.szsk` | **`SZSK0009` 日英・口語・ゲーム統一ニューラル文脈リランカー重み**（52 次元 Fusion） |
| `ngram_v7.szng` | N-gram 頻度統計テーブル |
| `sem_ruri_v1.szsm` | Ruri-v3 64 次元 INT8 量子化意味ベクトルテーブル |
| `NOTICE` | 同梱データセット・辞書・学習元モデルの帰属・ライセンス表記 |

---

## ベンチマーク結果（v1.1.0 公式計測）

CPU 1 スレッド（AVX2+FMA）・`skk_reranker_v11.szsk` + `merged_v9_games.szdk` + `colloc_v5.szcl` + `sem_ruri_v1.szsm` + `english_v1.tsv` での計測値です。

| ベンチマーク | 問数 | 辞書 Oracle | **Top-1** | **Top-3** | p50 | **p99** |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **AJIMEE-SKK Test（公式最終テスト）** | 748 | 99.73% | **90.37%** | **98.53%** | 46.6 μs | **0.173 ms** |
| **AJIMEE-SKK Dev** | 1,652 | 99.27% | **88.56%** | **98.18%** | 31.5 μs | **0.125 ms** |
| **AJIMEE-SKK Legacy v1** | 1,172 | 99.40% | **88.05%** | **97.70%** | 31.3 μs | **0.133 ms** |
| **Modern Proper v1（最新語・固有名詞）** | 60 | 100.00% | **95.00%** | **100.00%** | 21.7 μs | **0.040 ms** |
| **Broad Subculture v1（ボカロ・難読等）** | 100 | 99.00% | **98.00%** | **99.00%** | 23.7 μs | **0.059 ms** |
| **Games & Colloquial v1（ゲーム・口語・促音タイポ）** | 126 | 100.00% | **98.41%** | **99.21%** | 31.7 μs | **0.132 ms** |
| **Bilingual Collision v1（日英衝突＋タイポ）** | 170 | — | **95.29%** | **98.82%** | 49.4 μs | **0.155 ms** |

---

## 関連プロジェクト・ライセンス

- **ベンチマークデータセット**: [AJIMEE-SKK](https://github.com/code-onigiri/AJIMEE-SKK)（SKK / 現代語 / 難読語文脈変換ベンチマーク、3,572 問）
- **変更履歴**: [CHANGELOG.md](CHANGELOG.md)
- **ソースコードライセンス**: [MIT License](LICENSE)
- **同梱データ・モデル帰属表記**: [NOTICE](NOTICE)
