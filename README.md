# suzuri-ime

**suzuri-ime** は、超低遅延ニューラル文脈かな漢字変換エンジン `suzuri-skk` を組み込んだ、**SKK 派生ハイブリッド／通常 IME 両対応**の Fcitx5 日本語インプットメソッドです。

## アーキテクチャ（デーモン分離型）

```
[アプリ (Wayland/X11)] ──▶ [Fcitx5 + fcitx5-suzuri.so (C++20, ~141 KB)]
                                      │ Unix Domain Socket (~49 μs p50 RTT)
                                      ▼
                            [suzuri-server (Pure-Rust, 外部クレート依存ゼロ)]
                              ├── suzuri-ime-core (ローマ字・文節分割・2モード状態機械・ユーザー辞書)
                              └── suzuri-skk (181.7万語 .szdk + 587.7万共起 + Ruri-v3 + v9 NN)
```

- **高速起動 & 常駐**: `.szdk` バイナリ辞書＋モデル一式を約 **350 ms** で 1 度だけメモリへ読み込み、Fcitx5 からは薄い C++ アドオンが永続 Unix ソケット（`$XDG_RUNTIME_DIR/suzuri-ime.sock`）で通信します。
- **クラッシュ分離 & ホットリロード**: エンジン更新や辞書差し替え時に Fcitx5 本体を再起動する必要がありません（ソケット切断時は自動再接続・自動起動対応）。
- **左文脈の自動取得**: Fcitx5 の `SurroundingText` に対応し、非対応端末（ターミナル等）でもセッション内確定バッファへ自動フォールバックして文脈リランクを効かせます。

## 2 つの入力モード（実行時切替対応）

**`Ctrl + Shift + M`** または `fcitx5-configtool` の設定画面で、いつでも切り替えられます。

### 1. SKK 派生ハイブリッド（`SkkHybrid`・ステータス表示: `あ` / `ア` / `A` / `Ａ`）
- **基本は送りなし一括変換**: `Shift + 英字` または Sticky Shift `;` で `▽` を開始し、送り仮名を含めてそのまま `Space`（例: `▽とる` → `Space` で `取る / 撮る / 採る / 獲る` を左文脈で最適化）。
- **Meltype 風の日英シームレス変換（`▽` 限定・既定 ON）**: モード切替なしで `Shift+G` `oogle` → `Google`、`Shift+R` `ust` → `Rust`、`Shift+T` `ypeScript` → `TypeScript`、`Shift+G` `ithub` → `GitHub`、`Shift+N` `ixos` → `NixOS` のように英語・技術語と日本語を同じ `▽` 変換からシームレスに確定可能。
- **従来の明示 SKK 送りも併用可能**: クリーンなかな語幹の途中で再度 `Shift` / `;` を押すと `▽と*る` の明示送り変換。
- **主なキー**:
  - `Shift+英字` / `;`: `▽` 変換開始（`;` 2回押しで `;` 入力、`;2026nenn` 等で数値変換 `#` も動作）
  - `Space` / `↓` / `Tab`: 変換・次候補（`EnableDynamicCompletion` 有効時は `▽` 中の `Tab` で前方一致補完）
  - `x` / `↑` / `Shift+Tab`: 前候補
  - `1`〜`9`（設定でホームポジション `a s d f j k l` にも切替可）: 現在ページの候補を即確定
  - `Enter` / `Ctrl-j`: 確定（変換中なら次の文字入力でも SKK 流の自動確定）
  - `Ctrl+Backspace` / `Ctrl+/`: **確定直後の取り消し＆再変換**（誤学習の訂正記憶も自動 Undo）
  - `q`: かな↔カナ切替（`▽` 中はカタカナ変換して確定）
  - `l` / `L`: 半角英数 (`A`) / 全角英数 (`Ａ`) モード（`Ctrl-j` でひらがな復帰）
  - `z` プレフィックス記号: `zh/zj/zk/zl`→`←↓↑→`、`z.`→`…`、`z,`→`‥`、`z-`→`〜`、`z/`→`・`、`z[`/`z]`→`『』『』`
  - `/`: Abbrev モード（`/ai` → `AI`、`/nisa` → `NISA` 等）
  - `Ctrl-r`: **再帰的ユーザー辞書登録**（`▼読み【...】` の中で通常の漢字変換をしながら登録可、`~/.local/share/suzuri-ime/user_dict.utf8.skk` へ永続保存）
  - `X`（変換中）: ユーザー辞書から選択中候補を削除（パージ）
  - `F6` / `F7` / `F8` / `F9` / `F10`: ひらがな / カタカナ / 半角カナ / 全角英数（元ローマ字復元） / 半角英数（元ローマ字復元）
  - `←` / `→` / `Home` / `End` / `Delete`: `▽` 未確定文字列の途中カーソル編集
  - `Esc` / `Ctrl-g`: キャンセル

### 2. 通常 IME 風（`Standard`・ステータス表示: `あ[常]`）
- シフトなしでそのまま未確定 preedit に入り、`Space` で変換します。
- 単語なら直接 1 文節で変換、長文（例: `しゃしんをとる`）は自動で複数文節分割（`写真` | `を` | `撮る`）し、左文節の候補を変えると**後続文節をリアルタイム再リランク**します。
- **主なキー**:
  - `Space` / `↓` / `Tab`: 変換・次候補、`↑` / `Shift+Tab`: 前候補、`1`〜`9`（または `a s d f j k l`）: 選択
  - `←` / `→`: 対象文節の移動（未確定時は途中カーソル移動、`Home`/`End`/`Delete` 対応）
  - `Shift+←` / `Shift+→`: 対象文節の境界を 1 文字ずつ伸縮して再変換
  - `F6`〜`F10`: ひらがな / カタカナ / 半角カナ / 全角英数 / 半角英数（元ローマ字保持）
  - `Enter`: 全文節確定、`Ctrl+Backspace`: 直前の確定を取り消し、`Esc` / `Ctrl-g`: キャンセル

### 共通の永続化・詳細カスタマイズ機能
- **専用設定 GUI (`suzuri-settings`, Qt6・7 タブ構成)**: アプリランチャーまたは Fcitx5 ツールバーメニューの「設定画面を開く」から起動でき、以下のすべてを GUI から即時反映できます。
  1. **基本・トリガー**: 入力スタイル・起動時初期モード・ウィンドウ切替時のモード自動リセット・**Shift 単押し動作**（`suzuri ⇔ keyboard-jp` 双方向切替 / `あ ⇔ A` 切替 / `SKK ⇔ 通常` 切替・左右 Shift 指定）・`Shift+英字` 動作（変換開始 / 直接英字 / 英数トグル）・Sticky Shift・暗黙/明示送り・SKK 自動確定・Enter 改行透過・末尾 Space 登録遷移
  2. **キー設定（全 27 アクション完全カスタム）**: 任意のキーを直接押して割り当てる **キーキャプチャダイアログ**、**SKK / Emacs / Mozc プリセット**、複数キー同時割り当て・無効化、自由文字列の**候補選択キー (`CustomSelectChars`)** を `~/.config/suzuri-ime/keymap.tsv` へ保存して `suzuri-server` へライブ反映
  3. **日英・記号・補完**: Meltype 日英変換 ON/OFF・大文字小文字ポリシー（入力維持 / 小文字優先 / 先頭大文字優先）・未知語フォールバック・動的日付/数値変換・【オプトイン】`Tab` 前方一致補完・ローマ字プリセット（標準 / 【オプトイン】AZIK）・句読点スタイル・`z` 記号 ON/OFF
  4. **表示・学習・接続**: 1 ページ候補数・候補リスト縦/横レイアウト・注釈/マーカー表示・オンライン学習 ON/OFF（プライバシーモード）・MRU / 訂正記憶リランク重みの微調整・デーモン自動起動設定
  5. **ユーザー辞書** / **カスタムローマ字 (`~/.config/suzuri-ime/romaji.tsv`)** / **履歴管理＆ライブ試し打ち**
- **学習履歴の永続化**: MRU・文脈付き訂正記憶を `~/.local/share/suzuri-ime/history.tsv` へ自動保存・起動時復元
- **動的日付・数値変換**: `きょう`/`きのう`/`あした`/`いま`/`にちじ`（JST 日時）、`2026ねん`/`300えん` 等（アラビア数字・漢数字・全角数字）
- **Fcitx5 ツールバーメニュー**: パネルアイコンからスタイル切替・入力モード切替・辞書/ローマ字/キーマップ再読込・設定画面起動を操作可能

## ビルドとテスト

```bash
# 1. Rust コア＆デーモン（外部クレート依存ゼロ）
RUSTFLAGS="-C target-cpu=native" cargo test --release
RUSTFLAGS="-C target-cpu=native" cargo build --release

# 2. Unix ソケット E2E テスト（両モード＋文脈＋辞書登録＋レイテンシ計測）
python3 scripts/test_e2e_daemon.py

# 3. 対話 CLI シミュレータ
./target/release/suzuri_sim             # SKK 派生ハイブリッド
./target/release/suzuri_sim --standard  # 通常 IME モード

# 4. Fcitx5 C++20 アドオン（Nix ビルド）
nix build .#fcitx5-suzuri
# -> result/lib/fcitx5/fcitx5-suzuri.so
# -> result/share/fcitx5/addon/suzuri.conf
# -> result/share/fcitx5/inputmethod/suzuri.conf
```

## NixOS + Fcitx5 への導入例

### 方法 A: 今すぐ試し打ち（`nixos-rebuild` 不要）

```bash
./scripts/try_live_fcitx5.sh
fcitx5-configtool   # 「Suzuri」を追加して利用開始（hazkey と並存可能）
```

### 方法 B: NixOS モジュール（`nixosModules.suzuri` — `nix-hazkey` と同じ使い勝手）

`flake.nix` の `inputs` に追加:

```nix
suzuri-ime = {
  url = "github:code-onigiri/suzuri-ime";
  inputs.nixpkgs.follows = "nixpkgs";
};
```

`modules/japanese.nix` に追加（`services.hazkey` とそのまま並存できます）:

```nix
{ inputs, ... }:
{
  imports = [
    inputs.nix-hazkey.nixosModules.hazkey
    inputs.suzuri-ime.nixosModules.suzuri
  ];

  services.suzuri = {
    enable = true;
    defaultStyle = "skk_hybrid"; # or "standard"（起動後も Ctrl+Shift+M で切替可）
  };
}
```

辞書・モデル一式（`suzuri-data`、約 172 MB）は **`nixosModules.suzuri` により GitHub Releases (`v0.1.0`) から自動取得・設定されるため、手動配置は不要**です（カスタム辞書を使いたい場合は `services.suzuri.dataDir = "/path/to/dir";` で上書きできます）。

### 方法 C: 非 NixOS Linux でのデータ取得

```bash
mkdir -p ~/.local/share/suzuri-ime
curl -L https://github.com/code-onigiri/suzuri-ime/releases/download/v0.1.0/suzuri-data-v0.1.0.tar.zst \
  | tar --zstd -xf - -C ~/.local/share/suzuri-ime
```

同梱データ一覧:
- `merged_v8_modern.szdk`（181.7万語・高速バイナリ SKK 辞書）
- `colloc_v3.szcl`（587.7万共起ペア）
- `skk_reranker_v9.szsk`（`SZSK0008` ニューラルリランカー）
- `ngram_v7.szng`（N-gram 頻度表）
- `sem_ruri_v1.szsm`（Ruri-v3 64次元 INT8 意味ベクトル表）
