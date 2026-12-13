#include <QApplication>
#include <QCheckBox>
#include <QComboBox>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QFormLayout>
#include <QGroupBox>
#include <QHBoxLayout>
#include <QHeaderView>
#include <QJsonDocument>
#include <QJsonObject>
#include <QLabel>
#include <QLineEdit>
#include <QLocalSocket>
#include <QMainWindow>
#include <QMessageBox>
#include <QPlainTextEdit>
#include <QProcess>
#include <QPushButton>
#include <QSpinBox>
#include <QStandardPaths>
#include <QStatusBar>
#include <QTabWidget>
#include <QTableWidget>
#include <QTextStream>
#include <QVBoxLayout>
#include <QWidget>

#include <cstdlib>

namespace {

QString resolveSocketPath() {
    if (const char *s = std::getenv("SUZURI_IME_SOCKET"); s && *s) {
        return QString::fromUtf8(s);
    }
    if (const char *rt = std::getenv("XDG_RUNTIME_DIR"); rt && *rt) {
        return QString::fromUtf8(rt) + "/suzuri-ime.sock";
    }
    return "/tmp/suzuri-ime.sock";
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

bool sendServerRpc(const QJsonObject &req, QJsonObject &replyOut) {
    QLocalSocket sock;
    sock.connectToServer(resolveSocketPath());
    if (!sock.waitForConnected(400)) {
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
    QTextStream out(&f);
    for (const auto &p : items) {
        out << p.first << "=" << p.second << "\n";
    }
    return true;
}

} // namespace

class SuzuriSettingsWindow : public QMainWindow {
public:
    SuzuriSettingsWindow() {
        setWindowTitle("Suzuri IME 設定");
        resize(760, 620);

        auto *central = new QWidget(this);
        auto *root = new QVBoxLayout(central);
        root->setContentsMargins(14, 12, 14, 12);
        root->setSpacing(10);

        // Header bar with daemon connection indicator
        auto *header = new QHBoxLayout();
        auto *title = new QLabel("<b>Suzuri IME 設定</b>", this);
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
        tabs_->addTab(buildGeneralTab(), "一般・入力");
        tabs_->addTab(buildUserDictTab(), "ユーザー辞書");
        tabs_->addTab(buildRomajiTab(), "カスタムローマ字");
        tabs_->addTab(buildHistoryTab(), "学習履歴");
        tabs_->addTab(buildTestTab(), "テスト・ショートカット");
        root->addWidget(tabs_, 1);

        setCentralWidget(central);

        loadGeneralSettings();
        loadUserDict();
        loadCustomRomaji();
        loadHistory();
        refreshDaemonStatus();
    }

private:
    QWidget *buildGeneralTab() {
        auto *w = new QWidget(this);
        auto *vbox = new QVBoxLayout(w);

        auto *inputBox = new QGroupBox("入力スタイル・操作", w);
        auto *form = new QFormLayout(inputBox);

        styleCombo_ = new QComboBox(inputBox);
        styleCombo_->addItem("SKK派生ハイブリッド（送りなし一括＋SKK送り）", "SkkHybrid");
        styleCombo_->addItem("通常IME風（常時未確定＋自動文節分割）", "Standard");
        form->addRow("既定の入力スタイル:", styleCombo_);

        stickyEdit_ = new QLineEdit(";", inputBox);
        stickyEdit_->setMaxLength(1);
        stickyEdit_->setMaximumWidth(80);
        stickyEdit_->setPlaceholderText("空で無効");
        form->addRow("Sticky Shift キー (SKK):", stickyEdit_);

        selectKeysCombo_ = new QComboBox(inputBox);
        selectKeysCombo_->addItem("数字キー (1〜9)", "Digits");
        selectKeysCombo_->addItem("ホームポジション (a s d f j k l)", "HomeRow");
        form->addRow("候補選択キー:", selectKeysCombo_);

        punctCombo_ = new QComboBox(inputBox);
        punctCombo_->addItem("「、」「。」 (標準)", "Jp");
        punctCombo_->addItem("「，」「．」 (全角カンマ・ピリオド)", "WideCommaPeriod");
        punctCombo_->addItem("「、」「．」", "JpCommaWidePeriod");
        punctCombo_->addItem("「，」「。」", "WideCommaJpPeriod");
        form->addRow("句読点スタイル:", punctCombo_);

        pageSizeSpin_ = new QSpinBox(inputBox);
        pageSizeSpin_->setRange(1, 9);
        pageSizeSpin_->setValue(9);
        form->addRow("1ページの候補数:", pageSizeSpin_);

        showAnnCheck_ = new QCheckBox("辞書注釈（[現代]・[ボカロ・難読]・[英語] 等）を表示する", inputBox);
        showAnnCheck_->setChecked(true);
        form->addRow("", showAnnCheck_);

        bilingualCheck_ = new QCheckBox(
            "Shift 変換モード（▽）で Meltype 風の日英シームレス変換を有効にする", inputBox);
        bilingualCheck_->setChecked(true);
        form->addRow("", bilingualCheck_);

        vbox->addWidget(inputBox);

        auto *optBox = new QGroupBox("オプトイン拡張機能", w);
        auto *optForm = new QFormLayout(optBox);

        dynCompCheck_ = new QCheckBox("前方一致の動的補完（▽/未確定中に Tab で補完）を有効にする", optBox);
        dynCompCheck_->setChecked(false);
        optForm->addRow("", dynCompCheck_);

        romajiPresetCombo_ = new QComboBox(optBox);
        romajiPresetCombo_->addItem("標準ローマ字 (Standard)", "Standard");
        romajiPresetCombo_->addItem("AZIK 拡張ローマ字 (Azik)", "Azik");
        optForm->addRow("ローマ字プリセット:", romajiPresetCombo_);

        vbox->addWidget(optBox);

        auto *srvBox = new QGroupBox("デーモン接続設定", w);
        auto *srvForm = new QFormLayout(srvBox);

        autoStartCheck_ = new QCheckBox("suzuri-server 未起動時に Fcitx5 から自動起動する", srvBox);
        autoStartCheck_->setChecked(true);
        srvForm->addRow("", autoStartCheck_);

        serverCmdEdit_ = new QLineEdit("suzuri-server", srvBox);
        srvForm->addRow("サーバー起動コマンド:", serverCmdEdit_);

        vbox->addWidget(srvBox);

        auto *btnRow = new QHBoxLayout();
        auto *reloadBtn = new QPushButton("設定を読み直す", w);
        auto *applyBtn = new QPushButton("保存して即時反映", w);
        applyBtn->setDefault(true);
        connect(reloadBtn, &QPushButton::clicked, this, [this]() { loadGeneralSettings(); });
        connect(applyBtn, &QPushButton::clicked, this, [this]() { saveAndApplyGeneralSettings(); });
        btnRow->addStretch();
        btnRow->addWidget(reloadBtn);
        btnRow->addWidget(applyBtn);
        vbox->addLayout(btnRow);
        vbox->addStretch();

        return w;
    }

    QWidget *buildUserDictTab() {
        auto *w = new QWidget(this);
        auto *vbox = new QVBoxLayout(w);

        auto *pathLbl = new QLabel("保存先: " + userDictPath(), w);
        vbox->addWidget(pathLbl);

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

        auto *info = new QLabel(
            "カスタムローマ字ルール（保存先: " + customRomajiPath() +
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

    QWidget *buildHistoryTab() {
        auto *w = new QWidget(this);
        auto *vbox = new QVBoxLayout(w);

        histSummaryLbl_ = new QLabel("読み込み中...", w);
        vbox->addWidget(histSummaryLbl_);

        histView_ = new QPlainTextEdit(w);
        histView_->setReadOnly(true);
        vbox->addWidget(histView_, 1);

        auto *btns = new QHBoxLayout();
        auto *refBtn = new QPushButton("更新", w);
        auto *clearBtn = new QPushButton("学習履歴ファイルをクリア", w);
        connect(refBtn, &QPushButton::clicked, this, [this]() { loadHistory(); });
        connect(clearBtn, &QPushButton::clicked, this, [this]() {
            auto ans = QMessageBox::question(
                this, "確認",
                "学習履歴ファイル (history.tsv) を削除しますか？\n"
                "（次回 suzuri-server 再起動後に完全に初期化されます）");
            if (ans == QMessageBox::Yes) {
                QFile::remove(historyPath());
                loadHistory();
                statusBar()->showMessage("学習履歴ファイルを削除しました", 4000);
            }
        });
        btns->addStretch();
        btns->addWidget(refBtn);
        btns->addWidget(clearBtn);
        vbox->addLayout(btns);

        return w;
    }

    QWidget *buildTestTab() {
        auto *w = new QWidget(this);
        auto *vbox = new QVBoxLayout(w);

        auto *lbl = new QLabel("<b>試し打ちエリア</b>（変更した設定をそのまま確認できます）", w);
        vbox->addWidget(lbl);

        auto *testBox = new QPlainTextEdit(w);
        testBox->setPlaceholderText(
            "ここに直接入力して試せます...\n"
            "例: Shift+T oru Space / Shift+G oogle Space / Shift+H ello Space / Ctrl+Shift+M");
        testBox->setMaximumHeight(140);
        vbox->addWidget(testBox);

        auto *guide = new QPlainTextEdit(w);
        guide->setReadOnly(true);
        guide->setPlainText(
            "【主なショートカット一覧】\n"
            "・Ctrl + Shift + M  : SKK派生ハイブリッド (あ) ⇔ 通常IME (あ[常]) 切替\n"
            "・Shift + 英字 / ;   : ▽ 変換開始（送りなし一括変換＋Meltype風日英変換）\n"
            "・Space / Tab / ↓   : 変換・次候補（x / Shift+Tab / ↑ で前候補）\n"
            "・1〜9 / a-l         : 候補を即確定（設定で切替可）\n"
            "・Ctrl + Backspace   : 直前の確定を取り消して再変換（誤学習も Undo）\n"
            "・Ctrl + r           : 再帰的ユーザー辞書登録（▼読み【...】内で漢字変換可）\n"
            "・X (変換中)         : 選択中のユーザー辞書エントリを削除\n"
            "・q / l / L / /      : カタカナ切替 / 半角英数 / 全角英数 / Abbrev\n"
            "・z記号              : zh/zj/zk/zl(←↓↑→), z.(…), z,(‥), z-(〜), z/(・), z[/z](『』)\n"
            "・F6 / F7 / F8 / F9 / F10 : ひらがな / カタカナ / 半角カナ / 全角英数 / 半角英数\n"
            "・Shift + ← / →     : 文節の境界を伸縮（通常IMEモード）\n"
            "・← / → / Home / End / Delete : 未確定文字列の途中カーソル編集\n");
        vbox->addWidget(guide, 1);

        return w;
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

    void loadGeneralSettings() {
        auto kv = readSimpleIni(fcitxConfigPath());
        if (kv.contains("InputStyle")) setComboByData(styleCombo_, kv["InputStyle"]);
        if (kv.contains("StickyShift")) stickyEdit_->setText(kv["StickyShift"]);
        if (kv.contains("SelectKeys")) setComboByData(selectKeysCombo_, kv["SelectKeys"]);
        if (kv.contains("PunctStyle")) setComboByData(punctCombo_, kv["PunctStyle"]);
        if (kv.contains("RomajiPreset")) setComboByData(romajiPresetCombo_, kv["RomajiPreset"]);
        if (kv.contains("PageSize")) pageSizeSpin_->setValue(kv["PageSize"].toInt());
        if (kv.contains("ShowAnnotations")) showAnnCheck_->setChecked(kv["ShowAnnotations"] == "True");
        if (kv.contains("EnableDynamicCompletion")) {
            dynCompCheck_->setChecked(kv["EnableDynamicCompletion"] == "True");
        }
        if (kv.contains("EnableBilingualShift")) {
            bilingualCheck_->setChecked(kv["EnableBilingualShift"] == "True");
        }
        if (kv.contains("AutoStartServer")) autoStartCheck_->setChecked(kv["AutoStartServer"] == "True");
        if (kv.contains("ServerCommand")) serverCmdEdit_->setText(kv["ServerCommand"]);
    }

    void saveAndApplyGeneralSettings() {
        auto boolIni = [](bool b) -> QString { return b ? "True" : "False"; };
        const QString styleIni = styleCombo_->currentData().toString();
        const QString selectIni = selectKeysCombo_->currentData().toString();
        const QString punctIni = punctCombo_->currentData().toString();
        const QString romajiIni = romajiPresetCombo_->currentData().toString();

        QList<QPair<QString, QString>> items = {
            {"InputStyle", styleIni},
            {"StickyShift", stickyEdit_->text()},
            {"SelectKeys", selectIni},
            {"PunctStyle", punctIni},
            {"RomajiPreset", romajiIni},
            {"EnableDynamicCompletion", boolIni(dynCompCheck_->isChecked())},
            {"EnableBilingualShift", boolIni(bilingualCheck_->isChecked())},
            {"PageSize", QString::number(pageSizeSpin_->value())},
            {"ShowAnnotations", boolIni(showAnnCheck_->isChecked())},
            {"AutoStartServer", boolIni(autoStartCheck_->isChecked())},
            {"ServerCommand", serverCmdEdit_->text().trimmed()},
        };

        if (!writeSimpleIni(fcitxConfigPath(), items)) {
            QMessageBox::warning(this, "保存エラー", "設定ファイルの書き込みに失敗しました: " + fcitxConfigPath());
            return;
        }

        // Push live config directly to running suzuri-server!
        QString punctRpc = "jp";
        if (punctIni == "WideCommaPeriod") punctRpc = "wide_comma_period";
        else if (punctIni == "JpCommaWidePeriod") punctRpc = "jp_comma_wide_period";
        else if (punctIni == "WideCommaJpPeriod") punctRpc = "wide_comma_jp_period";

        QJsonObject req{
            {"op", "config"},
            {"style", styleIni == "Standard" ? "standard" : "skk_hybrid"},
            {"sticky_shift", stickyEdit_->text()},
            {"page_size", pageSizeSpin_->value()},
            {"show_annotations", showAnnCheck_->isChecked()},
            {"select_keys", selectIni == "HomeRow" ? "home_row" : "digits"},
            {"punct_style", punctRpc},
            {"romaji_preset", romajiIni == "Azik" ? "azik" : "standard"},
            {"dynamic_completion", dynCompCheck_->isChecked()},
            {"bilingual_shift", bilingualCheck_->isChecked()},
        };
        QJsonObject reply;
        bool pushed = sendServerRpc(req, reply);
        // Also ask fcitx5 to reload addon config if available
        QProcess::startDetached("fcitx5-remote", {"-r"});

        refreshDaemonStatus();
        statusBar()->showMessage(
            pushed ? "設定を保存し、suzuri-server へ即時反映しました！"
                   : "設定を保存しました（suzuri-server は未接続のため次回起動時に反映されます）",
            4500);
    }

    void loadUserDict() {
        udTable_->setRowCount(0);
        QFile f(userDictPath());
        if (!f.open(QIODevice::ReadOnly | QIODevice::Text)) {
            return;
        }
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
            if (!found) {
                grouped.append({key, {{surf, ann}}});
            }
        }
        QFileInfo fi(userDictPath());
        QDir().mkpath(fi.absolutePath());
        QFile f(userDictPath());
        if (!f.open(QIODevice::WriteOnly | QIODevice::Text | QIODevice::Truncate)) {
            QMessageBox::warning(this, "保存エラー", "ユーザー辞書の書き込みに失敗しました");
            return;
        }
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
            ok ? "ユーザー辞書を保存し、suzuri-server へリロードしました！"
               : "ユーザー辞書を保存しました",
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
            if (!k.isEmpty() && !v.isEmpty()) {
                out << k << "\t" << v << "\n";
            }
        }
        f.close();
        QJsonObject reply;
        bool ok = sendServerRpc({{"op", "reload_dict"}}, reply);
        statusBar()->showMessage(
            ok ? "カスタムローマ字を保存し、suzuri-server へ反映しました！"
               : "カスタムローマ字を保存しました",
            4000);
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

    QComboBox *styleCombo_ = nullptr;
    QLineEdit *stickyEdit_ = nullptr;
    QComboBox *selectKeysCombo_ = nullptr;
    QComboBox *punctCombo_ = nullptr;
    QSpinBox *pageSizeSpin_ = nullptr;
    QCheckBox *showAnnCheck_ = nullptr;
    QCheckBox *bilingualCheck_ = nullptr;
    QCheckBox *dynCompCheck_ = nullptr;
    QComboBox *romajiPresetCombo_ = nullptr;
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
