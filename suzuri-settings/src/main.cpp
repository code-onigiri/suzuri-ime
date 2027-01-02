#include <QApplication>
#include <QCheckBox>
#include <QComboBox>
#include <QDialog>
#include <QDialogButtonBox>
#include <QDir>
#include <QDoubleSpinBox>
#include <QFile>
#include <QFileInfo>
#include <QFormLayout>
#include <QGroupBox>
#include <QHBoxLayout>
#include <QHeaderView>
#include <QJsonDocument>
#include <QJsonObject>
#include <QKeyEvent>
#include <QLabel>
#include <QLineEdit>
#include <QLocalSocket>
#include <QMainWindow>
#include <QMessageBox>
#include <QPlainTextEdit>
#include <QProcess>
#include <QPushButton>
#include <QScrollArea>
#include <QSpinBox>
#include <QStatusBar>
#include <QTabWidget>
#include <QTableWidget>
#include <QTextStream>
#include <QVBoxLayout>
#include <QWidget>

#include <cerrno>
#include <cstdlib>
#include <sys/stat.h>
#include <unistd.h>

namespace {

QString resolveSocketPath() {
    if (const char *s = std::getenv("SUZURI_IME_SOCKET"); s && *s) {
        return QString::fromUtf8(s);
    }
    if (const char *rt = std::getenv("XDG_RUNTIME_DIR"); rt && *rt) {
        return QString::fromUtf8(rt) + "/suzuri-ime.sock";
    }
    return QString("/tmp/suzuri-ime-%1/suzuri-ime.sock")
        .arg(static_cast<qulonglong>(::getuid()));
}

QString xdgConfigHome() {
    if (const char *c = std::getenv("XDG_CONFIG_HOME"); c && *c) {
        return QString::fromUtf8(c);
    }
    return QDir::homePath() + "/.config";
}

QString xdgDataHome() {
    if (const char *d = std::getenv("XDG_DATA_HOME"); d && *d) {
        return QString::fromUtf8(d);
    }
    return QDir::homePath() + "/.local/share";
}

QString fcitxConfigPath() { return xdgConfigHome() + "/fcitx5/conf/suzuri.conf"; }
QString userDictPath() { return xdgDataHome() + "/suzuri-ime/user_dict.utf8.skk"; }
QString historyPath() { return xdgDataHome() + "/suzuri-ime/history.tsv"; }
QString customRomajiPath() { return xdgConfigHome() + "/suzuri-ime/romaji.tsv"; }
QString keymapPath() { return xdgConfigHome() + "/suzuri-ime/keymap.tsv"; }

QString debugLogPath() {
    if (const char *path = std::getenv("SUZURI_DEBUG_LOG_PATH"); path && *path) {
        return QFile::decodeName(path);
    }
    if (const char *state = std::getenv("XDG_STATE_HOME"); state && *state) {
        return QFile::decodeName(state) + "/suzuri-ime/debug-input.jsonl";
    }
    return QDir::homePath() + "/.local/state/suzuri-ime/debug-input.jsonl";
}

bool clearLocalDebugLogs() {
    const QString path = QDir::current().absoluteFilePath(debugLogPath());
    const QFileInfo fileInfo(path);
    const QString parent = fileInfo.absolutePath();
    for (QString dir = parent;;) {
        if (QFileInfo(dir).isSymLink()) {
            return false;
        }
        if (dir == "/") {
            break;
        }
        dir = QFileInfo(dir).absolutePath();
    }
    struct stat info {};
    if (lstat(QFile::encodeName(parent).constData(), &info) != 0) {
        return errno == ENOENT;
    }
    if (!S_ISDIR(info.st_mode) || info.st_uid != getuid() || (info.st_mode & 0022) != 0) {
        return false;
    }
    bool removed = true;
    for (int generation = 0; generation <= 3; ++generation) {
        const QString name = generation == 0 ? path : path + "." + QString::number(generation);
        if (lstat(QFile::encodeName(name).constData(), &info) != 0) {
            removed = (errno == ENOENT) && removed;
        } else if (!S_ISREG(info.st_mode) || info.st_uid != getuid() || info.st_nlink != 1 ||
                   !QFile::remove(name)) {
            removed = false;
        }
    }
    return removed;
}

bool sendServerRpc(const QJsonObject &req, QJsonObject &replyOut, bool *connected = nullptr) {
    QLocalSocket sock;
    sock.connectToServer(resolveSocketPath());
    const bool isConnected = sock.waitForConnected(400);
    if (connected) {
        *connected = isConnected;
    }
    if (!isConnected) {
        return false;
    }
    QByteArray wire = QJsonDocument(req).toJson(QJsonDocument::Compact);
    wire.append('\n');
    sock.write(wire);
    if (!sock.waitForBytesWritten(400)) {
        return false;
    }
    QByteArray buf;
    while (!buf.contains('\n')) {
        if (!sock.waitForReadyRead(600)) {
            return false;
        }
        buf.append(sock.readAll());
    }
    int nl = buf.indexOf('\n');
    QJsonParseError err;
    QJsonDocument doc = QJsonDocument::fromJson(buf.left(nl), &err);
    if (err.error != QJsonParseError::NoError || !doc.isObject()) {
        return false;
    }
    replyOut = doc.object();
    return replyOut.value("ok").toBool(false);
}

QMap<QString, QString> readSimpleIni(const QString &path) {
    QMap<QString, QString> kv;
    QFile f(path);
    if (!f.open(QIODevice::ReadOnly | QIODevice::Text)) {
        return kv;
    }
    QTextStream in(&f);
    while (!in.atEnd()) {
        QString line = in.readLine().trimmed();
        if (line.isEmpty() || line.startsWith('#') || line.startsWith('[') || line.startsWith(';')) {
            continue;
        }
        int eq = line.indexOf('=');
        if (eq > 0) {
            kv[line.left(eq).trimmed()] = line.mid(eq + 1).trimmed();
        }
    }
    return kv;
}

bool writeSimpleIni(const QString &path, const QList<QPair<QString, QString>> &items) {
    QFileInfo fi(path);
    QDir().mkpath(fi.absolutePath());
    QFile f(path);
    if (!f.open(QIODevice::WriteOnly | QIODevice::Text | QIODevice::Truncate)) {
        return false;
    }
    f.setPermissions(QFileDevice::ReadOwner | QFileDevice::WriteOwner);
    QTextStream out(&f);
    for (const auto &p : items) {
        out << p.first << "=" << p.second << "\n";
    }
    return true;
}

struct ActionMeta {
    const char *id;
    const char *label;
    const char *defKeys;
};

constexpr ActionMeta kActions[] = {
    {"to_hiragana_mode", "ひらがなモードへ復帰", "Ctrl+j,Henkan,Hiragana_Katakana"},
    {"toggle_katakana", "カタカナ切替 / ▽カナ確定", "q"},
    {"mode_latin", "半角英数モードへ切替 (基本タブでON時のみ)", "Eisu_toggle"},
    {"mode_fullwidth_latin", "全角英数モードへ切替 (基本タブでON時のみ)", ""},
    {"start_abbrev", "Abbrev モード開始 (英字辞書変換)", "/"},
    {"sticky_shift", "Sticky Shift (▽開始 / 送り開始)", ";"},
    {"convert", "変換開始", "Space,Henkan"},
    {"next_candidate", "次の候補", "Space,Down,Tab,Henkan"},
    {"prev_candidate", "前の候補", "Up,Shift+Tab,x"},
    {"next_page", "次の候補ページ", "Page_Down"},
    {"prev_page", "前の候補ページ", "Page_Up"},
    {"commit", "確定", "Return,Ctrl+j"},
    {"cancel", "キャンセル", "Escape,Ctrl+g"},
    {"undo_commit", "直前の確定を取り消し＆再変換", "Ctrl+Backspace,Ctrl+/"},
    {"retro_convert", "Shift 押し忘れの後付け変換（直前のひらがなを変換）", "Ctrl+Shift+Space"},
    {"ja_to_en_convert", "日本語の読み → 英語へ変換（和英変換）", "Ctrl+e"},
    {"emoji_convert", "絵文字・顔文字ピッカーへ切替（日本語/英語コード対応）", "Ctrl+Shift+E"},
    {"register_word", "再帰ユーザー辞書登録を開始", "Ctrl+r"},
    {"purge_word", "ユーザー辞書から候補を削除", "X"},
    {"dynamic_complete", "動的補完を実行 (オプトイン)", "Tab"},
    {"fn_hiragana", "ひらがな即時確定", "F6"},
    {"fn_katakana", "カタカナ即時確定", "F7"},
    {"fn_halfwidth_kata", "半角カタカナ即時確定", "F8"},
    {"fn_fullwidth_ascii", "全角英数即時確定 (元ローマ字)", "F9"},
    {"fn_halfwidth_ascii", "半角英数即時確定 (元ローマ字)", "F10"},
};

QString qtKeyEventToSpec(QKeyEvent *ev) {
    int k = ev->key();
    if (k == Qt::Key_Shift || k == Qt::Key_Control || k == Qt::Key_Alt || k == Qt::Key_Meta) {
        return {};
    }
    auto mods = ev->modifiers();
    QString prefix;
    if (mods & Qt::ControlModifier) prefix += "Ctrl+";
    if (mods & Qt::AltModifier) prefix += "Alt+";

    auto specialName = [&]() -> QString {
        switch (k) {
        case Qt::Key_Space: return "Space";
        case Qt::Key_Return:
        case Qt::Key_Enter: return "Return";
        case Qt::Key_Escape: return "Escape";
        case Qt::Key_Backspace: return "Backspace";
        case Qt::Key_Delete: return "Delete";
        case Qt::Key_Tab: return "Tab";
        case Qt::Key_Backtab: return "Shift+Tab";
        case Qt::Key_Left: return "Left";
        case Qt::Key_Right: return "Right";
        case Qt::Key_Up: return "Up";
        case Qt::Key_Down: return "Down";
        case Qt::Key_Home: return "Home";
        case Qt::Key_End: return "End";
        case Qt::Key_PageUp: return "Page_Up";
        case Qt::Key_PageDown: return "Page_Down";
        case Qt::Key_F6: return "F6";
        case Qt::Key_F7: return "F7";
        case Qt::Key_F8: return "F8";
        case Qt::Key_F9: return "F9";
        case Qt::Key_F10: return "F10";
        case Qt::Key_Henkan: return "Henkan";
        case Qt::Key_Muhenkan: return "Muhenkan";
        case Qt::Key_Hiragana_Katakana: return "Hiragana_Katakana";
        case Qt::Key_Eisu_toggle: return "Eisu_toggle";
        default: return {};
        }
    }();

    if (!specialName.isEmpty()) {
        if ((mods & Qt::ShiftModifier) && !specialName.startsWith("Shift+")) {
            prefix += "Shift+";
        }
        return prefix + specialName;
    }

    QString txt = ev->text();
    if (!txt.isEmpty() && txt[0].isPrint()) {
        QChar ch = txt[0];
        if (ch == ',') return prefix + "comma";
        if ((mods & Qt::ControlModifier) || (mods & Qt::AltModifier)) {
            if (mods & Qt::ShiftModifier) prefix += "Shift+";
            if (k >= Qt::Key_A && k <= Qt::Key_Z) {
                char c = static_cast<char>((mods & Qt::ShiftModifier) ? ('A' + (k - Qt::Key_A))
                                                                      : ('a' + (k - Qt::Key_A)));
                return prefix + QChar(c);
            }
            return prefix + ch;
        }
        return ch;
    }

    if (k >= Qt::Key_A && k <= Qt::Key_Z) {
        if (mods & Qt::ShiftModifier) prefix += "Shift+";
        char c = static_cast<char>((mods & Qt::ShiftModifier) ? ('A' + (k - Qt::Key_A))
                                                              : ('a' + (k - Qt::Key_A)));
        return prefix + QChar(c);
    }
    return {};
}

class KeyCaptureDialog : public QDialog {
public:
    explicit KeyCaptureDialog(const QString &actionLabel, QWidget *parent = nullptr)
        : QDialog(parent) {
        setWindowTitle("キー入力をキャプチャ");
        resize(380, 140);
        auto *lay = new QVBoxLayout(this);
        lay->addWidget(new QLabel("<b>" + actionLabel + "</b>", this));
        prompt_ = new QLabel("割り当てたいキー（または修飾キー＋キー）を押してください...", this);
        prompt_->setAlignment(Qt::AlignCenter);
        lay->addWidget(prompt_, 1);
        auto *cancelBtn = new QPushButton("キャンセル", this);
        connect(cancelBtn, &QPushButton::clicked, this, &QDialog::reject);
        lay->addWidget(cancelBtn);
    }

    QString capturedSpec() const { return captured_; }

protected:
    void keyPressEvent(QKeyEvent *ev) override {
        QString spec = qtKeyEventToSpec(ev);
        if (!spec.isEmpty()) {
            captured_ = spec;
            accept();
        }
    }

private:
    QLabel *prompt_ = nullptr;
    QString captured_;
};

QScrollArea *wrapScroll(QWidget *inner) {
    auto *sa = new QScrollArea();
    sa->setWidgetResizable(true);
    sa->setFrameShape(QFrame::NoFrame);
    sa->setWidget(inner);
    return sa;
}

} // namespace

class SuzuriSettingsWindow : public QMainWindow {
public:
    SuzuriSettingsWindow() {
        setWindowTitle("Suzuri IME 詳細設定");
        resize(860, 680);

        auto *central = new QWidget(this);
        auto *root = new QVBoxLayout(central);
        root->setContentsMargins(14, 12, 14, 12);
        root->setSpacing(10);

        // Header bar
        auto *header = new QHBoxLayout();
        auto *title = new QLabel("<b>Suzuri IME 詳細設定</b>", this);
        QFont tf = title->font();
        tf.setPointSize(tf.pointSize() + 3);
        title->setFont(tf);

        statusBadge_ = new QLabel("確認中...", this);
        auto *pingBtn = new QPushButton("接続確認", this);
        connect(pingBtn, &QPushButton::clicked, this, [this]() { refreshDaemonStatus(); });

        header->addWidget(title);
        header->addStretch();
        header->addWidget(statusBadge_);
        header->addWidget(pingBtn);
        root->addLayout(header);

        tabs_ = new QTabWidget(this);
        tabs_->addTab(wrapScroll(buildTriggersTab()), "基本・トリガー");
        tabs_->addTab(buildKeymapTab(), "キー設定");
        tabs_->addTab(wrapScroll(buildBilingualTab()), "日英・記号・補完");
        tabs_->addTab(wrapScroll(buildDisplayLearningTab()), "表示・学習・接続");
        tabs_->addTab(buildUserDictTab(), "ユーザー辞書");
        tabs_->addTab(buildRomajiTab(), "カスタムローマ字");
        tabs_->addTab(buildHistoryAndTestTab(), "履歴・テスト");
        root->addWidget(tabs_, 1);

        // Unified bottom apply bar
        auto *bottom = new QHBoxLayout();
        auto *resetDefBtn = new QPushButton("設定を初期値に戻す", this);
        auto *reloadAllBtn = new QPushButton("ファイルから再読込", this);
        auto *applyAllBtn = new QPushButton("設定を保存して即時反映", this);
        applyAllBtn->setDefault(true);
        connect(resetDefBtn, &QPushButton::clicked, this, [this]() { resetSettingsToDefaults(); });
        connect(reloadAllBtn, &QPushButton::clicked, this, [this]() {
            loadGeneralSettings();
            loadKeymap();
            statusBar()->showMessage("設定を再読み込みしました", 3000);
        });
        connect(applyAllBtn, &QPushButton::clicked, this, [this]() {
            saveKeymap(false);
            saveAndApplyGeneralSettings();
        });
        bottom->addWidget(resetDefBtn);
        bottom->addStretch();
        bottom->addWidget(reloadAllBtn);
        bottom->addWidget(applyAllBtn);
        root->addLayout(bottom);

        setCentralWidget(central);

        loadGeneralSettings();
        loadKeymap();
        loadUserDict();
        loadCustomRomaji();
        loadHistory();
        refreshDaemonStatus();
    }

private:
    QWidget *buildTriggersTab() {
        auto *w = new QWidget();
        auto *vbox = new QVBoxLayout(w);

        auto *modeBox = new QGroupBox("入力モード・基本動作（SKK派生ハイブリッド）", w);
        auto *mForm = new QFormLayout(modeBox);

        initialModeCombo_ = new QComboBox(modeBox);
        initialModeCombo_->addItem("ひらがな (あ)", "Hiragana");
        initialModeCombo_->addItem("カタカナ (ア)", "Katakana");
        initialModeCombo_->addItem("半角英数 (A)", "Latin");
        initialModeCombo_->addItem("全角英数 (Ａ)", "FullwidthLatin");
        mForm->addRow("起動時・初期入力モード:", initialModeCombo_);

        resetOnFocusCheck_ =
            new QCheckBox("ウィンドウ切替（フォーカス移動）時に初期モードへ自動リセットする", modeBox);
        mForm->addRow("", resetOnFocusCheck_);

        enableLatinSwitchCheck_ = new QCheckBox(
            "半角英数 (A) / 全角英数 (Ａ) モード切替キーを有効にする（日英変換を使う場合は OFF 推奨）",
            modeBox);
        enableLatinSwitchCheck_->setChecked(false);
        enableLatinSwitchCheck_->setToolTip(
            "OFF の場合、l / L / 英数キーで誤って A・Ａ モードに入らず、"
            "Shift+L (Linux/LINE/LLM) や la/ltu (ぁ/っ) をそのまま入力できます。");
        mForm->addRow("", enableLatinSwitchCheck_);
        vbox->addWidget(modeBox);

        auto *shiftBox = new QGroupBox("Shift キー・変換トリガーの詳細設定", w);
        auto *sForm = new QFormLayout(shiftBox);

        shiftTapActionCombo_ = new QComboBox(shiftBox);
        shiftTapActionCombo_->addItem("無効（何もしない）", "None");
        shiftTapActionCombo_->addItem("Fcitx5 の suzuri ⇔ keyboard-jp (ja) を切替", "ToggleSuzuriAndJp");
        shiftTapActionCombo_->addItem("Suzuri 内の ひらがな (あ) ⇔ 半角英数 (A) を切替", "ToggleLatinMode");
        sForm->addRow("単発 Shift タップ（押してすぐ離す）:", shiftTapActionCombo_);

        shiftTapSideCombo_ = new QComboBox(shiftBox);
        shiftTapSideCombo_->addItem("左右どちらの Shift でも反応", "Both");
        shiftTapSideCombo_->addItem("左 Shift のみ", "LeftOnly");
        shiftTapSideCombo_->addItem("右 Shift のみ", "RightOnly");
        sForm->addRow("単発 Shift タップの対象キー:", shiftTapSideCombo_);

        shiftActionCombo_ = new QComboBox(shiftBox);
        shiftActionCombo_->addItem("▽ 変換モードを開始（SKK標準＋Meltype日英）", "StartConversion");
        shiftActionCombo_->addItem("一時的にそのまま大文字英字を確定（▽はStickyShift専用）", "DirectAscii");
        shiftActionCombo_->addItem("半角英数モード (A) へ切り替えて入力", "ToggleLatin");
        sForm->addRow("Shift + 英字の動作 (SKK待機中):", shiftActionCombo_);

        stickyEdit_ = new QLineEdit(";", shiftBox);
        stickyEdit_->setMaxLength(1);
        stickyEdit_->setMaximumWidth(80);
        stickyEdit_->setPlaceholderText("空で無効");
        sForm->addRow("Sticky Shift キー:", stickyEdit_);

        vbox->addWidget(shiftBox);

        auto *okuriBox = new QGroupBox("送り仮名・確定の細かい挙動", w);
        auto *oForm = new QFormLayout(okuriBox);

        allowImplicitOkuriCheck_ = new QCheckBox("送りなし一括変換を許可する（例: ▽とる → 取る/撮る/採る）", okuriBox);
        allowImplicitOkuriCheck_->setChecked(true);
        oForm->addRow("", allowImplicitOkuriCheck_);

        allowExplicitOkuriCheck_ = new QCheckBox(
            "単語途中の Shift で明示 SKK 送り (▽と*る) を行う（OFF にすると途中 Shift はすべて CamelCase 英字扱い）",
            okuriBox);
        allowExplicitOkuriCheck_->setChecked(true);
        oForm->addRow("", allowExplicitOkuriCheck_);

        skkAutoCommitCheck_ = new QCheckBox("変換中 (▼) に次の文字を打ったら自動確定して続けて入力する", okuriBox);
        skkAutoCommitCheck_->setChecked(true);
        oForm->addRow("", skkAutoCommitCheck_);

        enterNewlineCheck_ = new QCheckBox("変換確定の Enter で改行も同時にアプリへ送る", okuriBox);
        oForm->addRow("", enterNewlineCheck_);

        spaceRegCheck_ = new QCheckBox("最後の候補を超えて Space を押すと再帰ユーザー辞書登録へ入る（OFF は先頭へループ）", okuriBox);
        spaceRegCheck_->setChecked(true);
        oForm->addRow("", spaceRegCheck_);

        vbox->addWidget(okuriBox);
        vbox->addStretch();
        return w;
    }

    QWidget *buildKeymapTab() {
        auto *w = new QWidget(this);
        auto *vbox = new QVBoxLayout(w);

        auto *topRow = new QHBoxLayout();
        topRow->addWidget(new QLabel("候補選択キー:", w));
        selectKeysCombo_ = new QComboBox(w);
        selectKeysCombo_->addItem("数字キー (1〜9)", "Digits");
        selectKeysCombo_->addItem("ホームポジション (a s d f j k l)", "HomeRow");
        topRow->addWidget(selectKeysCombo_);
        topRow->addWidget(new QLabel("自由指定 (優先):", w));
        customSelectEdit_ = new QLineEdit(w);
        customSelectEdit_->setPlaceholderText("例: asdfghjkl / 12345qwert（空なら左の設定）");
        customSelectEdit_->setMaxLength(9);
        topRow->addWidget(customSelectEdit_, 1);
        vbox->addLayout(topRow);

        auto *presetRow = new QHBoxLayout();
        presetRow->addWidget(new QLabel("キーマップ プリセット:", w));
        auto *pSkk = new QPushButton("日英ハイブリッド標準", w);
        auto *pSkkClassic = new QPushButton("SKK クラシック (l/L あり)", w);
        auto *pEmacs = new QPushButton("Emacs / Ctrl 寄り", w);
        auto *pMozc = new QPushButton("Mozc / 通常IME 寄り", w);
        connect(pSkk, &QPushButton::clicked, this, [this]() { applyKeymapPreset("skk"); });
        connect(pSkkClassic, &QPushButton::clicked, this, [this]() { applyKeymapPreset("skk_classic"); });
        connect(pEmacs, &QPushButton::clicked, this, [this]() { applyKeymapPreset("emacs"); });
        connect(pMozc, &QPushButton::clicked, this, [this]() { applyKeymapPreset("mozc"); });
        presetRow->addWidget(pSkk);
        presetRow->addWidget(pSkkClassic);
        presetRow->addWidget(pEmacs);
        presetRow->addWidget(pMozc);
        presetRow->addStretch();
        vbox->addLayout(presetRow);

        kmTable_ = new QTableWidget(0, 3, w);
        kmTable_->setHorizontalHeaderLabels({"アクション", "キー割り当て (カンマ区切り・ダブルクリック編集可)", "ID"});
        kmTable_->horizontalHeader()->setSectionResizeMode(0, QHeaderView::ResizeToContents);
        kmTable_->horizontalHeader()->setSectionResizeMode(1, QHeaderView::Stretch);
        kmTable_->horizontalHeader()->setSectionResizeMode(2, QHeaderView::ResizeToContents);
        kmTable_->setSelectionBehavior(QAbstractItemView::SelectRows);
        for (const auto &m : kActions) {
            int r = kmTable_->rowCount();
            kmTable_->insertRow(r);
            auto *lblItem = new QTableWidgetItem(QString::fromUtf8(m.label));
            lblItem->setFlags(lblItem->flags() & ~Qt::ItemIsEditable);
            auto *keyItem = new QTableWidgetItem(QString::fromUtf8(m.defKeys));
            auto *idItem = new QTableWidgetItem(QString::fromUtf8(m.id));
            idItem->setFlags(idItem->flags() & ~Qt::ItemIsEditable);
            kmTable_->setItem(r, 0, lblItem);
            kmTable_->setItem(r, 1, keyItem);
            kmTable_->setItem(r, 2, idItem);
        }
        vbox->addWidget(kmTable_, 1);

        auto *btnRow = new QHBoxLayout();
        auto *capReplaceBtn = new QPushButton("キーを押して置換...", w);
        auto *capAddBtn = new QPushButton("キーを押して追加...", w);
        auto *clearRowBtn = new QPushButton("割り当て解除", w);
        auto *defRowBtn = new QPushButton("選択行を既定に戻す", w);
        auto *saveKmBtn = new QPushButton("キーマップを保存＆即時反映", w);

        connect(capReplaceBtn, &QPushButton::clicked, this, [this]() { captureKeyForSelectedRow(false); });
        connect(capAddBtn, &QPushButton::clicked, this, [this]() { captureKeyForSelectedRow(true); });
        connect(clearRowBtn, &QPushButton::clicked, this, [this]() {
            int r = kmTable_->currentRow();
            if (r >= 0) kmTable_->item(r, 1)->setText("");
        });
        connect(defRowBtn, &QPushButton::clicked, this, [this]() {
            int r = kmTable_->currentRow();
            if (r >= 0 && r < static_cast<int>(std::size(kActions))) {
                kmTable_->item(r, 1)->setText(QString::fromUtf8(kActions[r].defKeys));
            }
        });
        connect(saveKmBtn, &QPushButton::clicked, this, [this]() { saveKeymap(true); });

        btnRow->addWidget(capReplaceBtn);
        btnRow->addWidget(capAddBtn);
        btnRow->addWidget(clearRowBtn);
        btnRow->addWidget(defRowBtn);
        btnRow->addStretch();
        btnRow->addWidget(saveKmBtn);
        vbox->addLayout(btnRow);

        return w;
    }

    QWidget *buildBilingualTab() {
        auto *w = new QWidget();
        auto *vbox = new QVBoxLayout(w);

        auto *biBox = new QGroupBox("Meltype 風 日英シームレス変換（▽ モード限定）", w);
        auto *biForm = new QFormLayout(biBox);

        bilingualCheck_ = new QCheckBox("Shift 変換モード (▽) で英語・技術語と日本語を同時変換する", biBox);
        bilingualCheck_->setChecked(true);
        biForm->addRow("", bilingualCheck_);

        bilingualCaseCombo_ = new QComboBox(biBox);
        bilingualCaseCombo_->addItem("入力ケース優先（Shift+H→Hello / ;h→hello）", "PreserveTyped");
        bilingualCaseCombo_->addItem("常に小文字を優先 (hello)", "PreferLower");
        bilingualCaseCombo_->addItem("常に先頭大文字を優先 (Hello)", "PreferCapitalized");
        biForm->addRow("一般英単語の大文字・小文字方針:", bilingualCaseCombo_);

        fallbackEnCheck_ = new QCheckBox(
            "辞書未載の識別子（例: Suzuri / MyVar）も日本語候補の後ろに英語候補として追加する", biBox);
        fallbackEnCheck_->setChecked(true);
        biForm->addRow("", fallbackEnCheck_);
        vbox->addWidget(biBox);

        auto *dynBox = new QGroupBox("動的候補・補完（オプトイン含む）", w);
        auto *dForm = new QFormLayout(dynBox);

        dynDateCheck_ = new QCheckBox("動的日付・時刻候補（きょう / あした / いま / にちじ）を有効にする", dynBox);
        dynDateCheck_->setChecked(true);
        dForm->addRow("", dynDateCheck_);

        dynNumCheck_ = new QCheckBox("動的数値変換（;2026nenn → 2026年 / 二〇二六年 等）を有効にする", dynBox);
        dynNumCheck_->setChecked(true);
        dForm->addRow("", dynNumCheck_);

        emojiCheck_ = new QCheckBox("絵文字・顔文字を通常変換候補にも表示する（▽ねこ / ▽かおもじ / /fire 等）", dynBox);
        emojiCheck_->setChecked(true);
        dForm->addRow("", emojiCheck_);

        dynCompCheck_ = new QCheckBox("【オプトイン】前方一致の動的補完（Tab キーで長い読みを自動補完）", dynBox);
        dynCompCheck_->setChecked(false);
        dForm->addRow("", dynCompCheck_);
        vbox->addWidget(dynBox);

        auto *symBox = new QGroupBox("ローマ字・句読点・記号", w);
        auto *syForm = new QFormLayout(symBox);

        romajiPresetCombo_ = new QComboBox(symBox);
        romajiPresetCombo_->addItem("標準ローマ字 (Standard)", "Standard");
        romajiPresetCombo_->addItem("【オプトイン】AZIK 拡張ローマ字", "Azik");
        syForm->addRow("ローマ字プリセット:", romajiPresetCombo_);

        punctCombo_ = new QComboBox(symBox);
        punctCombo_->addItem("「、」「。」 (標準)", "Jp");
        punctCombo_->addItem("「，」「．」 (全角カンマ・ピリオド)", "WideCommaPeriod");
        punctCombo_->addItem("「、」「．」", "JpCommaWidePeriod");
        punctCombo_->addItem("「，」「。」", "WideCommaJpPeriod");
        syForm->addRow("句読点スタイル:", punctCombo_);

        zSymbolsCheck_ = new QCheckBox("z プレフィックス記号（zh/zj/zk/zl→←↓↑→, z.→…, z-→〜, z/→・）を有効にする", symBox);
        zSymbolsCheck_->setChecked(true);
        syForm->addRow("", zSymbolsCheck_);
        vbox->addWidget(symBox);

        vbox->addStretch();
        return w;
    }

    QWidget *buildDisplayLearningTab() {
        auto *w = new QWidget();
        auto *vbox = new QVBoxLayout(w);

        auto *dispBox = new QGroupBox("候補ウィンドウ・プレエディット表示", w);
        auto *dForm = new QFormLayout(dispBox);

        pageSizeSpin_ = new QSpinBox(dispBox);
        pageSizeSpin_->setRange(1, 9);
        pageSizeSpin_->setValue(9);
        dForm->addRow("1ページの候補数:", pageSizeSpin_);

        candLayoutCombo_ = new QComboBox(dispBox);
        candLayoutCombo_->addItem("縦並び (Vertical)", "Vertical");
        candLayoutCombo_->addItem("横並び (Horizontal)", "Horizontal");
        dForm->addRow("候補リストの並び方向:", candLayoutCombo_);

        showAnnCheck_ = new QCheckBox("辞書注釈（[現代]・[ボカロ・難読]・[英語] 等）を表示する", dispBox);
        showAnnCheck_->setChecked(true);
        dForm->addRow("", showAnnCheck_);

        showMarkersCheck_ = new QCheckBox("SKK マーカー（▽ / ▼）をプレエディット先頭に表示する", dispBox);
        showMarkersCheck_->setChecked(true);
        dForm->addRow("", showMarkersCheck_);
        vbox->addWidget(dispBox);

        auto *lrnBox = new QGroupBox("オンライン学習・リランク重み", w);
        auto *lForm = new QFormLayout(lrnBox);

        learnCheck_ = new QCheckBox("確定履歴 (MRU) と文脈付き訂正記憶を学習・永続化する（OFF でプライバシーモード）", lrnBox);
        learnCheck_->setChecked(true);
        lForm->addRow("", learnCheck_);

        mruWeightSpin_ = new QDoubleSpinBox(lrnBox);
        mruWeightSpin_->setRange(0.0, 1.5);
        mruWeightSpin_->setSingleStep(0.05);
        mruWeightSpin_->setDecimals(2);
        mruWeightSpin_->setValue(0.20);
        lForm->addRow("MRU (直近確定語) の重み:", mruWeightSpin_);

        corrWeightSpin_ = new QDoubleSpinBox(lrnBox);
        corrWeightSpin_->setRange(0.0, 5.0);
        corrWeightSpin_->setSingleStep(0.25);
        corrWeightSpin_->setDecimals(2);
        corrWeightSpin_->setValue(3.50);
        lForm->addRow("文脈付き訂正記憶の強さ:", corrWeightSpin_);
        vbox->addWidget(lrnBox);

        auto *srvBox = new QGroupBox("デーモン接続", w);
        auto *sForm = new QFormLayout(srvBox);

        autoStartCheck_ = new QCheckBox("suzuri-server 未起動時に Fcitx5 から自動起動する", srvBox);
        autoStartCheck_->setChecked(true);
        sForm->addRow("", autoStartCheck_);

        serverCmdEdit_ = new QLineEdit("suzuri-server", srvBox);
        sForm->addRow("サーバー起動コマンド:", serverCmdEdit_);
        vbox->addWidget(srvBox);

        auto *debugBox = new QGroupBox("入力デバッグログ", w);
        auto *debugForm = new QFormLayout(debugBox);
        enableDebugLogCheck_ = new QCheckBox("キー・変換操作を端末内に記録する（パスワード・機密欄を除く）", debugBox);
        debugForm->addRow(enableDebugLogCheck_);
        auto *logPath = new QLabel("既定の保存先: " + debugLogPath()
                                   + "\n確認コマンド: suzuri-server review-log", debugBox);
        logPath->setTextFormat(Qt::PlainText);
        logPath->setWordWrap(true);
        logPath->setTextInteractionFlags(Qt::TextSelectableByMouse);
        debugForm->addRow(logPath);
        auto *clearLog = new QPushButton("入力デバッグログを削除", debugBox);
        connect(clearLog, &QPushButton::clicked, this, [this]() { clearDebugLogs(); });
        debugForm->addRow(clearLog);
        vbox->addWidget(debugBox);

        vbox->addStretch();
        return w;
    }

    QWidget *buildUserDictTab() {
        auto *w = new QWidget(this);
        auto *vbox = new QVBoxLayout(w);
        vbox->addWidget(new QLabel("保存先: " + userDictPath(), w));

        auto *addRow = new QHBoxLayout();
        udReadingEdit_ = new QLineEdit(w);
        udReadingEdit_->setPlaceholderText("読み（例: すずり）");
        udSurfaceEdit_ = new QLineEdit(w);
        udSurfaceEdit_->setPlaceholderText("表記（例: 硯IME）");
        udAnnEdit_ = new QLineEdit(w);
        udAnnEdit_->setPlaceholderText("注釈（任意）");
        auto *addBtn = new QPushButton("追加", w);
        connect(addBtn, &QPushButton::clicked, this, [this]() { addUserDictRow(); });
        addRow->addWidget(udReadingEdit_, 2);
        addRow->addWidget(udSurfaceEdit_, 2);
        addRow->addWidget(udAnnEdit_, 2);
        addRow->addWidget(addBtn);
        vbox->addLayout(addRow);

        udFilterEdit_ = new QLineEdit(w);
        udFilterEdit_->setPlaceholderText("フィルタ検索（読み・表記）...");
        connect(udFilterEdit_, &QLineEdit::textChanged, this, [this](const QString &q) {
            for (int r = 0; r < udTable_->rowCount(); ++r) {
                bool match = q.isEmpty();
                if (!match) {
                    for (int c = 0; c < 3; ++c) {
                        auto *it = udTable_->item(r, c);
                        if (it && it->text().contains(q, Qt::CaseInsensitive)) {
                            match = true;
                            break;
                        }
                    }
                }
                udTable_->setRowHidden(r, !match);
            }
        });
        vbox->addWidget(udFilterEdit_);

        udTable_ = new QTableWidget(0, 3, w);
        udTable_->setHorizontalHeaderLabels({"読み", "表記", "注釈"});
        udTable_->horizontalHeader()->setStretchLastSection(true);
        udTable_->horizontalHeader()->setSectionResizeMode(0, QHeaderView::ResizeToContents);
        udTable_->horizontalHeader()->setSectionResizeMode(1, QHeaderView::ResizeToContents);
        udTable_->setSelectionBehavior(QAbstractItemView::SelectRows);
        vbox->addWidget(udTable_, 1);

        auto *btns = new QHBoxLayout();
        auto *delBtn = new QPushButton("選択行を削除", w);
        auto *reloadBtn = new QPushButton("再読込", w);
        auto *saveBtn = new QPushButton("保存して suzuri-server へ反映", w);
        connect(delBtn, &QPushButton::clicked, this, [this]() {
            int r = udTable_->currentRow();
            if (r >= 0) udTable_->removeRow(r);
        });
        connect(reloadBtn, &QPushButton::clicked, this, [this]() { loadUserDict(); });
        connect(saveBtn, &QPushButton::clicked, this, [this]() { saveUserDict(); });
        btns->addWidget(delBtn);
        btns->addStretch();
        btns->addWidget(reloadBtn);
        btns->addWidget(saveBtn);
        vbox->addLayout(btns);
        return w;
    }

    QWidget *buildRomajiTab() {
        auto *w = new QWidget(this);
        auto *vbox = new QVBoxLayout(w);
        auto *info = new QLabel("カスタムローマ字テーブル（保存先: " + customRomajiPath() +
                                    "）。標準/AZIK テーブルより優先されます。",
                                w);
        info->setWordWrap(true);
        vbox->addWidget(info);

        auto *addRow = new QHBoxLayout();
        rmKeyEdit_ = new QLineEdit(w);
        rmKeyEdit_->setPlaceholderText("ローマ字（例: z@）");
        rmValEdit_ = new QLineEdit(w);
        rmValEdit_->setPlaceholderText("出力（例: ☆）");
        auto *addBtn = new QPushButton("追加", w);
        connect(addBtn, &QPushButton::clicked, this, [this]() {
            const QString k = rmKeyEdit_->text().trimmed().toLower();
            const QString v = rmValEdit_->text().trimmed();
            if (k.isEmpty() || v.isEmpty()) return;
            int row = rmTable_->rowCount();
            rmTable_->insertRow(row);
            rmTable_->setItem(row, 0, new QTableWidgetItem(k));
            rmTable_->setItem(row, 1, new QTableWidgetItem(v));
            rmKeyEdit_->clear();
            rmValEdit_->clear();
        });
        addRow->addWidget(rmKeyEdit_, 1);
        addRow->addWidget(rmValEdit_, 2);
        addRow->addWidget(addBtn);
        vbox->addLayout(addRow);

        rmTable_ = new QTableWidget(0, 2, w);
        rmTable_->setHorizontalHeaderLabels({"ローマ字", "出力文字列"});
        rmTable_->horizontalHeader()->setStretchLastSection(true);
        rmTable_->setSelectionBehavior(QAbstractItemView::SelectRows);
        vbox->addWidget(rmTable_, 1);

        auto *btns = new QHBoxLayout();
        auto *delBtn = new QPushButton("選択行を削除", w);
        auto *saveBtn = new QPushButton("保存してリロード", w);
        connect(delBtn, &QPushButton::clicked, this, [this]() {
            int r = rmTable_->currentRow();
            if (r >= 0) rmTable_->removeRow(r);
        });
        connect(saveBtn, &QPushButton::clicked, this, [this]() { saveCustomRomaji(); });
        btns->addWidget(delBtn);
        btns->addStretch();
        btns->addWidget(saveBtn);
        vbox->addLayout(btns);
        return w;
    }

    QWidget *buildHistoryAndTestTab() {
        auto *w = new QWidget(this);
        auto *vbox = new QVBoxLayout(w);

        vbox->addWidget(new QLabel("<b>試し打ちエリア</b>（変更した設定・キーマップをすぐ確認できます）", w));
        auto *testBox = new QPlainTextEdit(w);
        testBox->setPlaceholderText("ここに直接入力して確認...");
        testBox->setMaximumHeight(110);
        vbox->addWidget(testBox);

        histSummaryLbl_ = new QLabel("読み込み中...", w);
        vbox->addWidget(histSummaryLbl_);

        histView_ = new QPlainTextEdit(w);
        histView_->setReadOnly(true);
        vbox->addWidget(histView_, 1);

        auto *btns = new QHBoxLayout();
        auto *refBtn = new QPushButton("履歴を更新", w);
        auto *clearBtn = new QPushButton("学習履歴ファイルをクリア", w);
        connect(refBtn, &QPushButton::clicked, this, [this]() { loadHistory(); });
        connect(clearBtn, &QPushButton::clicked, this, [this]() {
            if (QMessageBox::question(this, "確認", "学習履歴ファイル (history.tsv) を削除しますか？") ==
                QMessageBox::Yes) {
                clearHistory();
            }
        });
        btns->addStretch();
        btns->addWidget(refBtn);
        btns->addWidget(clearBtn);
        vbox->addLayout(btns);
        return w;
    }

    void captureKeyForSelectedRow(bool append) {
        int r = kmTable_->currentRow();
        if (r < 0) {
            QMessageBox::information(this, "キー設定", "先に一覧からアクション行を選択してください。");
            return;
        }
        KeyCaptureDialog dlg(kmTable_->item(r, 0)->text(), this);
        if (dlg.exec() == QDialog::Accepted && !dlg.capturedSpec().isEmpty()) {
            QString spec = dlg.capturedSpec();
            if (append) {
                QString cur = kmTable_->item(r, 1)->text().trimmed();
                if (cur.isEmpty()) {
                    kmTable_->item(r, 1)->setText(spec);
                } else {
                    auto parts = cur.split(',', Qt::SkipEmptyParts);
                    if (!parts.contains(spec)) parts.append(spec);
                    kmTable_->item(r, 1)->setText(parts.join(','));
                }
            } else {
                kmTable_->item(r, 1)->setText(spec);
            }
        }
    }

    void applyKeymapPreset(const QString &preset) {
        for (int r = 0; r < static_cast<int>(std::size(kActions)); ++r) {
            kmTable_->item(r, 1)->setText(QString::fromUtf8(kActions[r].defKeys));
        }
        auto setAction = [&](const QString &id, const QString &keys) {
            for (int r = 0; r < kmTable_->rowCount(); ++r) {
                if (kmTable_->item(r, 2)->text() == id) {
                    kmTable_->item(r, 1)->setText(keys);
                    break;
                }
            }
        };
        if (preset == "skk_classic") {
            setAction("mode_latin", "l,Eisu_toggle");
            setAction("mode_fullwidth_latin", "L");
            enableLatinSwitchCheck_->setChecked(true);
        } else if (preset == "emacs") {
            setAction("next_candidate", "Space,Ctrl+n,Down,Tab");
            setAction("prev_candidate", "Ctrl+p,Up,Shift+Tab,x");
            setAction("commit", "Ctrl+j,Ctrl+m,Return");
            setAction("cancel", "Ctrl+g,Escape");
            setAction("prev_segment", "Ctrl+b,Left");
            setAction("next_segment", "Ctrl+f,Right");
            setAction("shrink_segment", "Ctrl+i,Shift+Left");
            setAction("grow_segment", "Ctrl+o,Shift+Right");
        } else if (preset == "mozc") {
            setAction("next_candidate", "Space,Down,Tab,Henkan");
            setAction("prev_candidate", "Up,Shift+Tab");
            setAction("commit", "Return,Ctrl+m,Ctrl+j");
            setAction("cancel", "Escape,Ctrl+g");
            setAction("undo_commit", "Ctrl+Backspace,Ctrl+z");
        }
        statusBar()->showMessage("プリセットを反映しました（「保存して即時反映」で確定します）", 3500);
    }

    void loadKeymap() {
        for (int r = 0; r < static_cast<int>(std::size(kActions)); ++r) {
            kmTable_->item(r, 1)->setText(QString::fromUtf8(kActions[r].defKeys));
        }
        QFile f(keymapPath());
        if (!f.open(QIODevice::ReadOnly | QIODevice::Text)) return;
        QTextStream in(&f);
        while (!in.atEnd()) {
            // Do NOT trim trailing '\t' — an empty right-hand side (`action\t`) means disabled!
            QString rawLine = in.readLine();
            while (rawLine.endsWith('\r') || rawLine.endsWith('\n')) rawLine.chop(1);
            QString trimmed = rawLine.trimmed();
            if (trimmed.isEmpty() || trimmed.startsWith('#')) continue;
            int tabPos = rawLine.indexOf('\t');
            if (tabPos > 0) {
                QString id = rawLine.left(tabPos).trimmed();
                QString keys = rawLine.mid(tabPos + 1).trimmed();
                if (keys == "-" || keys.compare("none", Qt::CaseInsensitive) == 0) {
                    keys.clear();
                }
                for (int r = 0; r < kmTable_->rowCount(); ++r) {
                    if (kmTable_->item(r, 2)->text() == id) {
                        kmTable_->item(r, 1)->setText(keys);
                        break;
                    }
                }
            }
        }
    }

    void saveKeymap(bool notify) {
        QFileInfo fi(keymapPath());
        QDir().mkpath(fi.absolutePath());
        QFile f(keymapPath());
        if (!f.open(QIODevice::WriteOnly | QIODevice::Text | QIODevice::Truncate)) {
            if (notify) QMessageBox::warning(this, "保存エラー", "keymap.tsv の保存に失敗しました");
            return;
        }
        f.setPermissions(QFileDevice::ReadOwner | QFileDevice::WriteOwner);
        QTextStream out(&f);
        out << "# suzuri-ime custom keymap (action<TAB>Key1,Key2,...)\n";
        for (int r = 0; r < kmTable_->rowCount(); ++r) {
            out << kmTable_->item(r, 2)->text() << "\t" << kmTable_->item(r, 1)->text().trimmed() << "\n";
        }
        f.close();
        QJsonObject reply;
        bool ok = sendServerRpc({{"op", "reload_dict"}}, reply);
        if (notify) {
            statusBar()->showMessage(
                ok ? "キーマップを保存し、suzuri-server へ即時反映しました！"
                   : "キーマップを保存しました",
                4000);
        }
    }

    void refreshDaemonStatus() {
        QJsonObject reply;
        if (sendServerRpc({{"op", "ping"}}, reply)) {
            double mb = reply.value("dict_mb").toDouble(0.0);
            int sess = reply.value("sessions").toInt(0);
            statusBadge_->setText(
                QString("<span style='color:#2ecc71;font-weight:bold;'>● suzuri-server 接続中</span>"
                        " (辞書 %1 MB / セッション %2)")
                    .arg(mb, 0, 'f', 1)
                    .arg(sess));
        } else {
            statusBadge_->setText(
                "<span style='color:#e74c3c;font-weight:bold;'>○ suzuri-server 未接続</span>");
        }
    }

    void setComboByData(QComboBox *cb, const QString &val) {
        int idx = cb->findData(val);
        if (idx >= 0) cb->setCurrentIndex(idx);
    }

    void resetSettingsToDefaults() {
        setComboByData(initialModeCombo_, "Hiragana");
        setComboByData(shiftTapActionCombo_, "None");
        setComboByData(shiftTapSideCombo_, "Both");
        setComboByData(shiftActionCombo_, "StartConversion");
        stickyEdit_->setText(";");
        allowImplicitOkuriCheck_->setChecked(true);
        allowExplicitOkuriCheck_->setChecked(true);
        skkAutoCommitCheck_->setChecked(true);
        enterNewlineCheck_->setChecked(false);
        spaceRegCheck_->setChecked(true);
        resetOnFocusCheck_->setChecked(false);
        enableLatinSwitchCheck_->setChecked(false);
        bilingualCheck_->setChecked(true);
        setComboByData(bilingualCaseCombo_, "PreserveTyped");
        fallbackEnCheck_->setChecked(true);
        dynDateCheck_->setChecked(true);
        dynNumCheck_->setChecked(true);
        emojiCheck_->setChecked(true);
        dynCompCheck_->setChecked(false);
        zSymbolsCheck_->setChecked(true);
        setComboByData(punctCombo_, "Jp");
        setComboByData(romajiPresetCombo_, "Standard");
        setComboByData(selectKeysCombo_, "Digits");
        customSelectEdit_->clear();
        pageSizeSpin_->setValue(9);
        setComboByData(candLayoutCombo_, "Vertical");
        showAnnCheck_->setChecked(true);
        showMarkersCheck_->setChecked(true);
        learnCheck_->setChecked(true);
        enableDebugLogCheck_->setChecked(false);
        mruWeightSpin_->setValue(0.20);
        corrWeightSpin_->setValue(3.50);
        autoStartCheck_->setChecked(true);
        serverCmdEdit_->setText("suzuri-server");
        applyKeymapPreset("skk");
        statusBar()->showMessage("全項目を初期値に戻しました（「保存して即時反映」で確定）", 4000);
    }

    void loadGeneralSettings() {
        auto kv = readSimpleIni(fcitxConfigPath());
        auto getBool = [&](const QString &k, bool def) {
            return kv.contains(k) ? (kv[k] == "True") : def;
        };
        if (kv.contains("InitialMode")) setComboByData(initialModeCombo_, kv["InitialMode"]);
        if (kv.contains("ShiftAction")) setComboByData(shiftActionCombo_, kv["ShiftAction"]);
        if (kv.contains("ShiftTapAction")) setComboByData(shiftTapActionCombo_, kv["ShiftTapAction"]);
        if (kv.contains("ShiftTapSide")) setComboByData(shiftTapSideCombo_, kv["ShiftTapSide"]);
        if (kv.contains("StickyShift")) stickyEdit_->setText(kv["StickyShift"]);
        allowImplicitOkuriCheck_->setChecked(getBool("AllowImplicitOkuri", true));
        allowExplicitOkuriCheck_->setChecked(getBool("AllowExplicitOkuri", true));
        skkAutoCommitCheck_->setChecked(getBool("SkkAutoCommit", true));
        enterNewlineCheck_->setChecked(getBool("EnterSendsNewline", false));
        spaceRegCheck_->setChecked(getBool("SpaceCyclesToRegister", true));
        resetOnFocusCheck_->setChecked(getBool("ResetModeOnFocusIn", false));
        enableLatinSwitchCheck_->setChecked(getBool("EnableLatinModeSwitch", false));

        bilingualCheck_->setChecked(getBool("EnableBilingualShift", true));
        if (kv.contains("BilingualCasePolicy")) setComboByData(bilingualCaseCombo_, kv["BilingualCasePolicy"]);
        fallbackEnCheck_->setChecked(getBool("IncludeFallbackEnglish", true));
        dynDateCheck_->setChecked(getBool("EnableDynamicDate", true));
        dynNumCheck_->setChecked(getBool("EnableDynamicNumeric", true));
        emojiCheck_->setChecked(getBool("EnableEmojiCandidates", true));
        dynCompCheck_->setChecked(getBool("EnableDynamicCompletion", false));
        zSymbolsCheck_->setChecked(getBool("EnableZSymbols", true));
        if (kv.contains("PunctStyle")) setComboByData(punctCombo_, kv["PunctStyle"]);
        if (kv.contains("RomajiPreset")) setComboByData(romajiPresetCombo_, kv["RomajiPreset"]);

        if (kv.contains("SelectKeys")) setComboByData(selectKeysCombo_, kv["SelectKeys"]);
        if (kv.contains("CustomSelectChars")) customSelectEdit_->setText(kv["CustomSelectChars"]);
        if (kv.contains("PageSize")) pageSizeSpin_->setValue(kv["PageSize"].toInt());
        if (kv.contains("CandidateLayout")) setComboByData(candLayoutCombo_, kv["CandidateLayout"]);
        showAnnCheck_->setChecked(getBool("ShowAnnotations", true));
        showMarkersCheck_->setChecked(getBool("ShowSkkMarkers", true));
        learnCheck_->setChecked(getBool("EnableHistoryLearning", true));
        enableDebugLogCheck_->setChecked(getBool("EnableDebugLog", false));
        if (kv.contains("MruWeight")) mruWeightSpin_->setValue(kv["MruWeight"].toDouble());
        if (kv.contains("CorrectionWeight")) corrWeightSpin_->setValue(kv["CorrectionWeight"].toDouble());
        autoStartCheck_->setChecked(getBool("AutoStartServer", true));
        if (kv.contains("ServerCommand")) serverCmdEdit_->setText(kv["ServerCommand"]);
    }

    void saveAndApplyGeneralSettings() {
        auto boolIni = [](bool b) -> QString { return b ? "True" : "False"; };
        const QString styleIni = "SkkHybrid";
        const QString initModeIni = initialModeCombo_->currentData().toString();
        const QString shiftActIni = shiftActionCombo_->currentData().toString();
        const QString shiftTapIni = shiftTapActionCombo_->currentData().toString();
        const QString shiftSideIni = shiftTapSideCombo_->currentData().toString();
        const QString selectIni = selectKeysCombo_->currentData().toString();
        const QString punctIni = punctCombo_->currentData().toString();
        const QString romajiIni = romajiPresetCombo_->currentData().toString();
        const QString biCaseIni = bilingualCaseCombo_->currentData().toString();
        const QString layoutIni = candLayoutCombo_->currentData().toString();

        QList<QPair<QString, QString>> items = {
            {"InputStyle", styleIni},
            {"InitialMode", initModeIni},
            {"ShiftAction", shiftActIni},
            {"ShiftTapAction", shiftTapIni},
            {"ShiftTapSide", shiftSideIni},
            {"StickyShift", stickyEdit_->text()},
            {"AllowImplicitOkuri", boolIni(allowImplicitOkuriCheck_->isChecked())},
            {"AllowExplicitOkuri", boolIni(allowExplicitOkuriCheck_->isChecked())},
            {"SkkAutoCommit", boolIni(skkAutoCommitCheck_->isChecked())},
            {"EnterSendsNewline", boolIni(enterNewlineCheck_->isChecked())},
            {"SpaceCyclesToRegister", boolIni(spaceRegCheck_->isChecked())},
            {"ResetModeOnFocusIn", boolIni(resetOnFocusCheck_->isChecked())},
            {"EnableLatinModeSwitch", boolIni(enableLatinSwitchCheck_->isChecked())},
            {"EnableBilingualShift", boolIni(bilingualCheck_->isChecked())},
            {"BilingualCasePolicy", biCaseIni},
            {"IncludeFallbackEnglish", boolIni(fallbackEnCheck_->isChecked())},
            {"EnableDynamicDate", boolIni(dynDateCheck_->isChecked())},
            {"EnableDynamicNumeric", boolIni(dynNumCheck_->isChecked())},
            {"EnableEmojiCandidates", boolIni(emojiCheck_->isChecked())},
            {"EnableDynamicCompletion", boolIni(dynCompCheck_->isChecked())},
            {"EnableZSymbols", boolIni(zSymbolsCheck_->isChecked())},
            {"PunctStyle", punctIni},
            {"RomajiPreset", romajiIni},
            {"SelectKeys", selectIni},
            {"CustomSelectChars", customSelectEdit_->text().trimmed()},
            {"PageSize", QString::number(pageSizeSpin_->value())},
            {"CandidateLayout", layoutIni},
            {"ShowAnnotations", boolIni(showAnnCheck_->isChecked())},
            {"ShowSkkMarkers", boolIni(showMarkersCheck_->isChecked())},
            {"EnableHistoryLearning", boolIni(learnCheck_->isChecked())},
            {"EnableDebugLog", boolIni(enableDebugLogCheck_->isChecked())},
            {"MruWeight", QString::number(mruWeightSpin_->value(), 'f', 2)},
            {"CorrectionWeight", QString::number(corrWeightSpin_->value(), 'f', 2)},
            {"AutoStartServer", boolIni(autoStartCheck_->isChecked())},
            {"ServerCommand", serverCmdEdit_->text().trimmed()},
        };

        if (!writeSimpleIni(fcitxConfigPath(), items)) {
            QMessageBox::warning(this, "保存エラー", "設定ファイルの書き込みに失敗しました: " + fcitxConfigPath());
            return;
        }

        auto mapLower = [](const QString &v, const QMap<QString, QString> &m, const QString &def) {
            return m.value(v, def);
        };
        QJsonObject req{
            {"op", "config"},
            {"style", styleIni == "Standard" ? "standard" : "skk_hybrid"},
            {"initial_mode",
             mapLower(initModeIni,
                      {{"Hiragana", "hiragana"},
                       {"Katakana", "katakana"},
                       {"Latin", "latin"},
                       {"FullwidthLatin", "fullwidth_latin"}},
                      "hiragana")},
            {"shift_action",
             mapLower(shiftActIni,
                      {{"StartConversion", "start_conversion"},
                       {"DirectAscii", "direct_ascii"},
                       {"ToggleLatin", "toggle_latin"}},
                      "start_conversion")},
            {"sticky_shift", stickyEdit_->text()},
            {"allow_implicit_okuri", allowImplicitOkuriCheck_->isChecked()},
            {"allow_explicit_okuri", allowExplicitOkuriCheck_->isChecked()},
            {"skk_auto_commit", skkAutoCommitCheck_->isChecked()},
            {"enter_sends_newline", enterNewlineCheck_->isChecked()},
            {"space_cycles_to_register", spaceRegCheck_->isChecked()},
            {"show_skk_markers", showMarkersCheck_->isChecked()},
            {"page_size", pageSizeSpin_->value()},
            {"show_annotations", showAnnCheck_->isChecked()},
            {"select_keys", selectIni == "HomeRow" ? "home_row" : "digits"},
            {"custom_select_chars", customSelectEdit_->text().trimmed()},
            {"punct_style",
             mapLower(punctIni,
                      {{"Jp", "jp"},
                       {"WideCommaPeriod", "wide_comma_period"},
                       {"JpCommaWidePeriod", "jp_comma_wide_period"},
                       {"WideCommaJpPeriod", "wide_comma_jp_period"}},
                      "jp")},
            {"enable_z_symbols", zSymbolsCheck_->isChecked()},
            {"romaji_preset", romajiIni == "Azik" ? "azik" : "standard"},
            {"dynamic_completion", dynCompCheck_->isChecked()},
            {"bilingual_shift", bilingualCheck_->isChecked()},
            {"bilingual_case_policy",
             mapLower(biCaseIni,
                      {{"PreserveTyped", "preserve_typed"},
                       {"PreferLower", "prefer_lower"},
                       {"PreferCapitalized", "prefer_capitalized"}},
                      "preserve_typed")},
            {"include_fallback_english", fallbackEnCheck_->isChecked()},
            {"enable_dynamic_date", dynDateCheck_->isChecked()},
            {"enable_dynamic_numeric", dynNumCheck_->isChecked()},
            {"enable_emoji_candidates", emojiCheck_->isChecked()},
            {"enable_history_learning", learnCheck_->isChecked()},
            {"enable_debug_log", enableDebugLogCheck_->isChecked()},
            {"reset_mode_on_focus_in", resetOnFocusCheck_->isChecked()},
            {"enable_latin_mode_switch", enableLatinSwitchCheck_->isChecked()},
            {"mru_weight", mruWeightSpin_->value()},
            {"correction_weight", corrWeightSpin_->value()},
        };

        QJsonObject reply;
        bool pushed = sendServerRpc(req, reply);
        QProcess::startDetached("fcitx5-remote", {"-r"});
        refreshDaemonStatus();
        statusBar()->showMessage(
            pushed ? "全設定とキーマップを保存し、suzuri-server & Fcitx5 へ即時反映しました！"
                   : "設定を保存しました（suzuri-server 未接続）",
            4500);
    }

    void loadUserDict() {
        udTable_->setRowCount(0);
        QFile f(userDictPath());
        if (!f.open(QIODevice::ReadOnly | QIODevice::Text)) return;
        QTextStream in(&f);
        while (!in.atEnd()) {
            QString line = in.readLine().trimmed();
            if (line.isEmpty() || line.startsWith(";;")) continue;
            int sp = line.indexOf(' ');
            if (sp <= 0) continue;
            QString key = line.left(sp).trimmed();
            QString body = line.mid(sp + 1).trimmed();
            if (!body.startsWith('/')) continue;
            for (const QString &raw : body.split('/', Qt::SkipEmptyParts)) {
                QString surf = raw;
                QString ann;
                int semi = raw.indexOf(';');
                if (semi >= 0) {
                    surf = raw.left(semi).trimmed();
                    ann = raw.mid(semi + 1).trimmed();
                }
                if (surf.isEmpty()) continue;
                int row = udTable_->rowCount();
                udTable_->insertRow(row);
                udTable_->setItem(row, 0, new QTableWidgetItem(key));
                udTable_->setItem(row, 1, new QTableWidgetItem(surf));
                udTable_->setItem(row, 2, new QTableWidgetItem(ann));
            }
        }
    }

    void addUserDictRow() {
        const QString r = udReadingEdit_->text().trimmed();
        const QString s = udSurfaceEdit_->text().trimmed();
        const QString a = udAnnEdit_->text().trimmed();
        if (r.isEmpty() || s.isEmpty()) return;
        udTable_->insertRow(0);
        udTable_->setItem(0, 0, new QTableWidgetItem(r));
        udTable_->setItem(0, 1, new QTableWidgetItem(s));
        udTable_->setItem(0, 2, new QTableWidgetItem(a));
        udReadingEdit_->clear();
        udSurfaceEdit_->clear();
        udAnnEdit_->clear();
    }

    void saveUserDict() {
        QList<QPair<QString, QList<QPair<QString, QString>>>> grouped;
        for (int r = 0; r < udTable_->rowCount(); ++r) {
            QString key = udTable_->item(r, 0) ? udTable_->item(r, 0)->text().trimmed() : "";
            QString surf = udTable_->item(r, 1) ? udTable_->item(r, 1)->text().trimmed() : "";
            QString ann = udTable_->item(r, 2) ? udTable_->item(r, 2)->text().trimmed() : "";
            if (key.isEmpty() || surf.isEmpty()) continue;
            bool found = false;
            for (auto &g : grouped) {
                if (g.first == key) {
                    g.second.append({surf, ann});
                    found = true;
                    break;
                }
            }
            if (!found) grouped.append({key, {{surf, ann}}});
        }
        QFileInfo fi(userDictPath());
        QDir().mkpath(fi.absolutePath());
        QFile f(userDictPath());
        if (!f.open(QIODevice::WriteOnly | QIODevice::Text | QIODevice::Truncate)) {
            QMessageBox::warning(this, "保存エラー", "ユーザー辞書の書き込みに失敗しました");
            return;
        }
        f.setPermissions(QFileDevice::ReadOwner | QFileDevice::WriteOwner);
        QTextStream out(&f);
        out << ";; suzuri-ime user dictionary (UTF-8 SKK)\n;; okuri-nasi entries.\n";
        for (const auto &g : grouped) {
            out << g.first << " /";
            for (const auto &e : g.second) {
                out << e.first;
                if (!e.second.isEmpty()) out << ";" << e.second;
                out << "/";
            }
            out << "\n";
        }
        f.close();
        QJsonObject reply;
        bool ok = sendServerRpc({{"op", "reload_dict"}}, reply);
        statusBar()->showMessage(
            ok ? "ユーザー辞書を保存し、suzuri-server へリロードしました！" : "ユーザー辞書を保存しました",
            4000);
    }

    void loadCustomRomaji() {
        rmTable_->setRowCount(0);
        QFile f(customRomajiPath());
        if (!f.open(QIODevice::ReadOnly | QIODevice::Text)) return;
        QTextStream in(&f);
        while (!in.atEnd()) {
            QString line = in.readLine().trimmed();
            if (line.isEmpty() || line.startsWith('#')) continue;
            auto parts = line.split('\t');
            if (parts.size() >= 2) {
                int row = rmTable_->rowCount();
                rmTable_->insertRow(row);
                rmTable_->setItem(row, 0, new QTableWidgetItem(parts[0].trimmed()));
                rmTable_->setItem(row, 1, new QTableWidgetItem(parts[1].trimmed()));
            }
        }
    }

    void saveCustomRomaji() {
        QFileInfo fi(customRomajiPath());
        QDir().mkpath(fi.absolutePath());
        QFile f(customRomajiPath());
        if (!f.open(QIODevice::WriteOnly | QIODevice::Text | QIODevice::Truncate)) {
            QMessageBox::warning(this, "保存エラー", "カスタムローマ字の書き込みに失敗しました");
            return;
        }
        QTextStream out(&f);
        out << "# suzuri-ime custom romaji table (romaji<TAB>output)\n";
        for (int r = 0; r < rmTable_->rowCount(); ++r) {
            QString k = rmTable_->item(r, 0) ? rmTable_->item(r, 0)->text().trimmed() : "";
            QString v = rmTable_->item(r, 1) ? rmTable_->item(r, 1)->text().trimmed() : "";
            if (!k.isEmpty() && !v.isEmpty()) out << k << "\t" << v << "\n";
        }
        f.close();
        QJsonObject reply;
        bool ok = sendServerRpc({{"op", "reload_dict"}}, reply);
        statusBar()->showMessage(
            ok ? "カスタムローマ字を保存し、suzuri-server へ反映しました！"
               : "カスタムローマ字を保存しました",
            4000);
    }

    void clearHistory() {
        // 起動中のデーモンはメモリ上の履歴を書き戻すため、削除はデーモンに依頼する。
        QJsonObject reply;
        bool daemonRunning = false;
        if (!sendServerRpc({{"op", "clear_history"}}, reply, &daemonRunning)) {
            const bool removed =
                !daemonRunning && (!QFile::exists(historyPath()) || QFile::remove(historyPath()));
            if (!removed) {
                QMessageBox::warning(this, "エラー",
                                     "学習履歴をクリアできませんでした。suzuri-server を再起動してから、もう一度お試しください。");
                return;
            }
        }
        loadHistory();
        statusBar()->showMessage("学習履歴を削除しました", 4000);
    }

    void clearDebugLogs() {
        QJsonObject reply;
        bool daemonRunning = false;
        if (!sendServerRpc({{"op", "clear_debug_log"}}, reply, &daemonRunning) &&
            (daemonRunning || !clearLocalDebugLogs())) {
            QMessageBox::warning(this, "エラー", "入力デバッグログを削除できませんでした。");
            return;
        }
        statusBar()->showMessage("入力デバッグログを削除しました（有効な場合、次の操作から再作成されます）", 4000);
    }

    void loadHistory() {
        QFile f(historyPath());
        if (!f.open(QIODevice::ReadOnly | QIODevice::Text)) {
            histSummaryLbl_->setText("保存先: " + historyPath() + " （履歴はまだありません）");
            histView_->setPlainText("");
            return;
        }
        int mruCount = 0;
        int corrCount = 0;
        QStringList preview;
        QTextStream in(&f);
        while (!in.atEnd()) {
            QString line = in.readLine();
            if (line.startsWith("M\t")) {
                ++mruCount;
                auto p = line.split('\t');
                if (p.size() >= 3 && preview.size() < 200) {
                    preview << QString("[MRU] %1 → %2").arg(p[1], p.mid(2).join(", "));
                }
            } else if (line.startsWith("C\t")) {
                ++corrCount;
                auto p = line.split('\t');
                if (p.size() >= 5 && preview.size() < 200) {
                    preview << QString("[訂正] %1: %2 (却下: %3)").arg(p[1], p[3], p[4]);
                }
            }
        }
        histSummaryLbl_->setText(
            QString("保存先: %1  |  MRU 読み数: %2  /  文脈付き訂正記憶: %3")
                .arg(historyPath())
                .arg(mruCount)
                .arg(corrCount));
        histView_->setPlainText(preview.join('\n'));
    }

    QLabel *statusBadge_ = nullptr;
    QTabWidget *tabs_ = nullptr;

    QComboBox *initialModeCombo_ = nullptr;
    QComboBox *shiftActionCombo_ = nullptr;
    QComboBox *shiftTapActionCombo_ = nullptr;
    QComboBox *shiftTapSideCombo_ = nullptr;
    QLineEdit *stickyEdit_ = nullptr;
    QCheckBox *allowImplicitOkuriCheck_ = nullptr;
    QCheckBox *allowExplicitOkuriCheck_ = nullptr;
    QCheckBox *skkAutoCommitCheck_ = nullptr;
    QCheckBox *enterNewlineCheck_ = nullptr;
    QCheckBox *spaceRegCheck_ = nullptr;
    QCheckBox *resetOnFocusCheck_ = nullptr;
    QCheckBox *enableLatinSwitchCheck_ = nullptr;

    QComboBox *selectKeysCombo_ = nullptr;
    QLineEdit *customSelectEdit_ = nullptr;
    QTableWidget *kmTable_ = nullptr;

    QCheckBox *bilingualCheck_ = nullptr;
    QComboBox *bilingualCaseCombo_ = nullptr;
    QCheckBox *fallbackEnCheck_ = nullptr;
    QCheckBox *dynDateCheck_ = nullptr;
    QCheckBox *dynNumCheck_ = nullptr;
    QCheckBox *emojiCheck_ = nullptr;
    QCheckBox *dynCompCheck_ = nullptr;
    QCheckBox *zSymbolsCheck_ = nullptr;
    QComboBox *punctCombo_ = nullptr;
    QComboBox *romajiPresetCombo_ = nullptr;

    QSpinBox *pageSizeSpin_ = nullptr;
    QComboBox *candLayoutCombo_ = nullptr;
    QCheckBox *showAnnCheck_ = nullptr;
    QCheckBox *showMarkersCheck_ = nullptr;
    QCheckBox *learnCheck_ = nullptr;
    QCheckBox *enableDebugLogCheck_ = nullptr;
    QDoubleSpinBox *mruWeightSpin_ = nullptr;
    QDoubleSpinBox *corrWeightSpin_ = nullptr;
    QCheckBox *autoStartCheck_ = nullptr;
    QLineEdit *serverCmdEdit_ = nullptr;

    QLineEdit *udReadingEdit_ = nullptr;
    QLineEdit *udSurfaceEdit_ = nullptr;
    QLineEdit *udAnnEdit_ = nullptr;
    QLineEdit *udFilterEdit_ = nullptr;
    QTableWidget *udTable_ = nullptr;

    QLineEdit *rmKeyEdit_ = nullptr;
    QLineEdit *rmValEdit_ = nullptr;
    QTableWidget *rmTable_ = nullptr;

    QLabel *histSummaryLbl_ = nullptr;
    QPlainTextEdit *histView_ = nullptr;
};

int main(int argc, char *argv[]) {
    QApplication app(argc, argv);
    app.setApplicationName("suzuri-settings");
    app.setOrganizationName("suzuri-ime");

    SuzuriSettingsWindow win;
    win.show();
    return app.exec();
}
