#include "suzuri_engine.h"
#include "json_lite.h"

#include <cstdlib>
#include <fcitx-utils/key.h>
#include <fcitx-utils/utf8.h>
#include <fcitx/candidatelist.h>
#include <fcitx/inputmethodentry.h>
#include <fcitx/inputpanel.h>
#include <fcitx/statusarea.h>
#include <fcitx/surroundingtext.h>
#include <fcitx/text.h>
#include <fcitx/userinterfacemanager.h>
#include <unistd.h>

namespace suzuri {

namespace {

class SuzuriCandidateWord : public fcitx::CandidateWord {
public:
    template <typename Self>
    static void applyAnnotation(Self &self, fcitx::Text &text, const std::string &ann) {
        if constexpr (requires { self.setComment(fcitx::Text{}); }) {
            self.setText(text);
            self.setComment(fcitx::Text(ann));
        } else {
            text.append(" ");
            text.append(ann);
            self.setText(text);
        }
    }

    SuzuriCandidateWord(SuzuriEngine *engine, int index, const CandidateItem &item)
        : engine_(engine), index_(index) {
        fcitx::Text text(item.surface);
        if (!item.annotation.empty()) {
            applyAnnotation(*this, text, item.annotation);
        } else {
            setText(text);
        }
    }

    void select(fcitx::InputContext *inputContext) const override {
        engine_->selectCandidate(inputContext, index_);
    }

private:
    SuzuriEngine *engine_;
    int index_;
};

} // namespace

SuzuriEngine::SuzuriEngine(fcitx::Instance *instance)
    : instance_(instance),
      factory_([](fcitx::InputContext &) { return new SuzuriState(); }) {
    instance_->inputContextManager().registerProperty("suzuriState", &factory_);
    globalKeyWatcher_ = instance_->watchEvent(
        fcitx::EventType::InputContextKeyEvent, fcitx::EventWatcherPhase::PreInputMethod,
        [this](fcitx::Event &event) {
            handleGlobalKeyEvent(static_cast<fcitx::KeyEvent &>(event));
        });
    initMenuActions();
    reloadConfig();
}

void SuzuriEngine::initMenuActions() {
    auto &uim = instance_->userInterfaceManager();
    menu_ = std::make_unique<fcitx::Menu>();
    menuAction_ = std::make_unique<fcitx::SimpleAction>();
    menuAction_->setShortText("硯");
    menuAction_->setLongText("Suzuri IME");
    menuAction_->setIcon("fcitx-skk");
    menuAction_->setMenu(menu_.get());
    uim.registerAction("suzuri-menu", menuAction_.get());

    auto addMenuItem = [&](const std::string &name, const std::string &label,
                           std::function<void(fcitx::InputContext *)> cb) {
        auto act = std::make_unique<fcitx::SimpleAction>();
        act->setShortText(label);
        act->setLongText(label);
        act->connect<fcitx::SimpleAction::Activated>(std::move(cb));
        uim.registerAction(name, act.get());
        menu_->addAction(act.get());
        subActions_.push_back(std::move(act));
    };

    addMenuItem("suzuri-style-skk", "スタイル: SKK派生ハイブリッド (Ctrl+Shift+M)",
                [this](fcitx::InputContext *ic) {
                    std::string lbl;
                    if (client_.sendSetStyle(sessionId(ic), "skk_hybrid", lbl) && !lbl.empty()) {
                        ic->propertyFor(&factory_)->modeLabel = lbl;
                        menuAction_->setShortText(lbl);
                        ic->updateUserInterface(fcitx::UserInterfaceComponent::StatusArea);
                    }
                });
    addMenuItem("suzuri-style-std", "スタイル: 通常IME (Ctrl+Shift+M)",
                [this](fcitx::InputContext *ic) {
                    std::string lbl;
                    if (client_.sendSetStyle(sessionId(ic), "standard", lbl) && !lbl.empty()) {
                        ic->propertyFor(&factory_)->modeLabel = lbl;
                        menuAction_->setShortText(lbl);
                        ic->updateUserInterface(fcitx::UserInterfaceComponent::StatusArea);
                    }
                });
    addMenuItem("suzuri-mode-hira", "モード: ひらがな (あ)", [this](fcitx::InputContext *ic) {
        std::string lbl;
        if (client_.sendSetMode(sessionId(ic), "hiragana", lbl) && !lbl.empty()) {
            ic->propertyFor(&factory_)->modeLabel = lbl;
            menuAction_->setShortText(lbl);
            ic->updateUserInterface(fcitx::UserInterfaceComponent::StatusArea);
        }
    });
    addMenuItem("suzuri-mode-kata", "モード: カタカナ (ア)", [this](fcitx::InputContext *ic) {
        std::string lbl;
        if (client_.sendSetMode(sessionId(ic), "katakana", lbl) && !lbl.empty()) {
            ic->propertyFor(&factory_)->modeLabel = lbl;
            menuAction_->setShortText(lbl);
            ic->updateUserInterface(fcitx::UserInterfaceComponent::StatusArea);
        }
    });
    addMenuItem("suzuri-mode-latin", "モード: 半角英数 (A)", [this](fcitx::InputContext *ic) {
        std::string lbl;
        if (client_.sendSetMode(sessionId(ic), "latin", lbl) && !lbl.empty()) {
            ic->propertyFor(&factory_)->modeLabel = lbl;
            menuAction_->setShortText(lbl);
            ic->updateUserInterface(fcitx::UserInterfaceComponent::StatusArea);
        }
    });
    addMenuItem("suzuri-mode-fwlatin", "モード: 全角英数 (Ａ)", [this](fcitx::InputContext *ic) {
        std::string lbl;
        if (client_.sendSetMode(sessionId(ic), "fullwidth_latin", lbl) && !lbl.empty()) {
            ic->propertyFor(&factory_)->modeLabel = lbl;
            menuAction_->setShortText(lbl);
            ic->updateUserInterface(fcitx::UserInterfaceComponent::StatusArea);
        }
    });
    addMenuItem("suzuri-reload", "ユーザー辞書・ローマ字設定を再読み込み",
                [this](fcitx::InputContext *) { client_.sendReloadDict(); });
    addMenuItem("suzuri-open-settings", "設定画面を開く (suzuri-settings)",
                [](fcitx::InputContext *) {
                    pid_t pid = ::fork();
                    if (pid == 0) {
                        ::setsid();
                        pid_t pid2 = ::fork();
                        if (pid2 == 0) {
                            ::execlp("suzuri-settings", "suzuri-settings",
                                     static_cast<char *>(nullptr));
                            ::_exit(127);
                        }
                        ::_exit(0);
                    }
                });
}

uint64_t SuzuriEngine::sessionId(fcitx::InputContext *ic) {
    return static_cast<uint64_t>(reinterpret_cast<uintptr_t>(ic));
}

std::string SuzuriEngine::extractSurroundingLeft(fcitx::InputContext *ic) {
    if (!ic->capabilityFlags().test(fcitx::CapabilityFlag::SurroundingText)) {
        return {};
    }
    const auto &st = ic->surroundingText();
    if (!st.isValid()) {
        return {};
    }
    const std::string &text = st.text();
    const unsigned int cursor = st.cursor();
    if (text.empty() || cursor == 0) {
        return {};
    }
    const size_t totalChars = fcitx::utf8::lengthValidated(text);
    if (totalChars == fcitx::utf8::INVALID_LENGTH) {
        return {};
    }
    const size_t endChar = std::min<size_t>(cursor, totalChars);
    const size_t startChar = endChar > 80 ? (endChar - 80) : 0;
    auto startIt = fcitx::utf8::nextNChar(text.begin(), startChar);
    auto endIt = fcitx::utf8::nextNChar(text.begin(), endChar);
    return std::string(startIt, endIt);
}

void SuzuriEngine::pushConfigToServer() {
    client_.setAutoStart(*config_.autoStartServer, *config_.serverCommand);
    ClientConfigPayload p;
    p.style = (*config_.inputStyle == SuzuriInputStyle::Standard) ? "standard" : "skk_hybrid";
    switch (*config_.initialMode) {
    case SuzuriInitialMode::Katakana:
        p.initialMode = "katakana";
        break;
    case SuzuriInitialMode::Latin:
        p.initialMode = "latin";
        break;
    case SuzuriInitialMode::FullwidthLatin:
        p.initialMode = "fullwidth_latin";
        break;
    default:
        p.initialMode = "hiragana";
        break;
    }
    switch (*config_.shiftAction) {
    case SuzuriShiftAction::DirectAscii:
        p.shiftAction = "direct_ascii";
        break;
    case SuzuriShiftAction::ToggleLatin:
        p.shiftAction = "toggle_latin";
        break;
    default:
        p.shiftAction = "start_conversion";
        break;
    }
    p.stickyShift = *config_.stickyShift;
    p.allowImplicitOkuri = *config_.allowImplicitOkuri;
    p.allowExplicitOkuri = *config_.allowExplicitOkuri;
    p.skkAutoCommit = *config_.skkAutoCommit;
    p.enterSendsNewline = *config_.enterSendsNewline;
    p.spaceCyclesToRegister = *config_.spaceCyclesToRegister;
    p.showSkkMarkers = *config_.showSkkMarkers;
    p.pageSize = *config_.pageSize;
    p.showAnnotations = *config_.showAnnotations;
    p.selectKeys = (*config_.selectKeys == SuzuriSelectKeys::HomeRow) ? "home_row" : "digits";
    p.customSelectChars = *config_.customSelectChars;
    switch (*config_.punctStyle) {
    case SuzuriPunctStyle::WideCommaPeriod:
        p.punctStyle = "wide_comma_period";
        break;
    case SuzuriPunctStyle::JpCommaWidePeriod:
        p.punctStyle = "jp_comma_wide_period";
        break;
    case SuzuriPunctStyle::WideCommaJpPeriod:
        p.punctStyle = "wide_comma_jp_period";
        break;
    default:
        p.punctStyle = "jp";
        break;
    }
    p.enableZSymbols = *config_.enableZSymbols;
    p.romajiPreset = (*config_.romajiPreset == SuzuriRomajiPreset::Azik) ? "azik" : "standard";
    p.dynamicCompletion = *config_.enableDynamicCompletion;
    p.bilingualShift = *config_.enableBilingualShift;
    switch (*config_.bilingualCasePolicy) {
    case SuzuriBilingualCasePolicy::PreferLower:
        p.bilingualCasePolicy = "prefer_lower";
        break;
    case SuzuriBilingualCasePolicy::PreferCapitalized:
        p.bilingualCasePolicy = "prefer_capitalized";
        break;
    default:
        p.bilingualCasePolicy = "preserve_typed";
        break;
    }
    p.includeFallbackEnglish = *config_.includeFallbackEnglish;
    p.enableDynamicDate = *config_.enableDynamicDate;
    p.enableDynamicNumeric = *config_.enableDynamicNumeric;
    p.enableHistoryLearning = *config_.enableHistoryLearning;
    p.resetModeOnFocusIn = *config_.resetModeOnFocusIn;
    p.enableLatinModeSwitch = *config_.enableLatinModeSwitch;
    auto parseDoubleOr = [](const std::string &s, double fallback) -> double {
        if (s.empty()) return fallback;
        char *end = nullptr;
        double v = std::strtod(s.c_str(), &end);
        return (end && end != s.c_str()) ? v : fallback;
    };
    p.mruWeight = parseDoubleOr(*config_.mruWeight, 0.20);
    p.correctionWeight = parseDoubleOr(*config_.correctionWeight, 3.50);
    client_.sendConfig(p);
}

void SuzuriEngine::handleGlobalKeyEvent(fcitx::KeyEvent &keyEvent) {
    if (*config_.shiftTapAction != SuzuriShiftTapAction::ToggleSuzuriAndJp) {
        return;
    }
    auto *ic = keyEvent.inputContext();
    if (!ic) {
        return;
    }
    auto *state = ic->propertyFor(&factory_);
    const auto *entry = instance_->inputMethodEntry(ic);
    const std::string imName = entry ? entry->uniqueName() : std::string();
    const bool isSuzuri = (imName == "suzuri");
    const bool isKeyboard = (imName.rfind("keyboard-", 0) == 0);
    if (!isSuzuri && !isKeyboard) {
        state->shiftTapPending = false;
        state->shiftTapSym = FcitxKey_None;
        return;
    }

    const auto key = keyEvent.rawKey();
    const auto rawSym = key.sym();
    if (keyEvent.isRelease()) {
        if (state->shiftTapPending && rawSym == state->shiftTapSym) {
            state->shiftTapPending = false;
            state->shiftTapSym = FcitxKey_None;
            if (isSuzuri) {
                instance_->deactivate();
            } else {
                instance_->setCurrentInputMethod(ic, "suzuri", false);
            }
            keyEvent.filterAndAccept();
        }
        return;
    }

    const auto states = key.states();
    const bool otherMods = states.test(fcitx::KeyState::Ctrl) ||
                           states.test(fcitx::KeyState::Alt) ||
                           states.test(fcitx::KeyState::Super);
    if (isTrackedShiftSym(rawSym) && !otherMods) {
        state->shiftTapPending = true;
        state->shiftTapSym = rawSym;
    } else {
        state->shiftTapPending = false;
        state->shiftTapSym = FcitxKey_None;
    }
}

bool SuzuriEngine::isTrackedShiftSym(fcitx::KeySym sym) const {
    switch (*config_.shiftTapSide) {
    case SuzuriShiftTapSide::LeftOnly:
        return sym == FcitxKey_Shift_L;
    case SuzuriShiftTapSide::RightOnly:
        return sym == FcitxKey_Shift_R;
    default:
        return sym == FcitxKey_Shift_L || sym == FcitxKey_Shift_R;
    }
}

void SuzuriEngine::handleShiftTapAction(fcitx::InputContext *ic) {
    auto *state = ic->propertyFor(&factory_);
    switch (*config_.shiftTapAction) {
    case SuzuriShiftTapAction::None:
        break;
    case SuzuriShiftTapAction::ToggleLatinMode: {
        std::string lbl;
        if (client_.sendToggleLatin(sessionId(ic), lbl) && !lbl.empty()) {
            state->modeLabel = lbl;
            if (menuAction_) menuAction_->setShortText(lbl);
            ic->inputPanel().reset();
            ic->updatePreedit();
            ic->updateUserInterface(fcitx::UserInterfaceComponent::StatusArea);
            ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel);
        }
        break;
    }
    case SuzuriShiftTapAction::ToggleSuzuriAndJp: {
        instance_->deactivate();
        break;
    }
    case SuzuriShiftTapAction::ToggleInputStyle: {
        std::string next = (state->modeLabel.find("[常]") != std::string::npos) ? "skk_hybrid" : "standard";
        std::string lbl;
        if (client_.sendSetStyle(sessionId(ic), next, lbl) && !lbl.empty()) {
            state->modeLabel = lbl;
            if (menuAction_) menuAction_->setShortText(lbl);
            ic->updateUserInterface(fcitx::UserInterfaceComponent::StatusArea);
        }
        break;
    }
    }
}

void SuzuriEngine::reloadConfig() {
    fcitx::readAsIni(config_, "conf/suzuri.conf");
    pushConfigToServer();
}

void SuzuriEngine::setConfig(const fcitx::RawConfig &config) {
    config_.load(config, true);
    fcitx::safeSaveAsIni(config_, "conf/suzuri.conf");
    pushConfigToServer();
}

void SuzuriEngine::activate(const fcitx::InputMethodEntry &, fcitx::InputContextEvent &event) {
    auto *ic = event.inputContext();
    auto *state = ic->propertyFor(&factory_);
    std::string label;
    if (client_.sendFocusIn(sessionId(ic), extractSurroundingLeft(ic), label) && !label.empty()) {
        state->modeLabel = label;
    }
    if (menuAction_) {
        menuAction_->setShortText(state->modeLabel);
        ic->statusArea().addAction(fcitx::StatusGroup::InputMethod, menuAction_.get());
    }
    ic->updateUserInterface(fcitx::UserInterfaceComponent::StatusArea);
}

void SuzuriEngine::deactivate(const fcitx::InputMethodEntry &entry,
                              fcitx::InputContextEvent &event) {
    reset(entry, event);
    client_.sendFocusOut(sessionId(event.inputContext()));
}

void SuzuriEngine::reset(const fcitx::InputMethodEntry &, fcitx::InputContextEvent &event) {
    auto *ic = event.inputContext();
    client_.sendReset(sessionId(ic));
    ic->inputPanel().reset();
    ic->updatePreedit();
    ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel);
}

std::string SuzuriEngine::subModeLabelImpl(const fcitx::InputMethodEntry &,
                                           fcitx::InputContext &inputContext) {
    return inputContext.propertyFor(&factory_)->modeLabel;
}

void SuzuriEngine::selectCandidate(fcitx::InputContext *ic, int index) {
    ServerResponse resp;
    if (client_.sendSelect(sessionId(ic), index, resp)) {
        applyResponse(ic, resp);
    }
}

void SuzuriEngine::keyEvent(const fcitx::InputMethodEntry &, fcitx::KeyEvent &keyEvent) {
    auto *ic = keyEvent.inputContext();
    auto *state = ic->propertyFor(&factory_);
    const auto key = keyEvent.rawKey();
    const auto rawSym = key.sym();

    // Standalone Shift tap detection for Suzuri-internal actions
    // (`ToggleSuzuriAndJp` is handled bidirectionally in `handleGlobalKeyEvent`)
    const bool localShiftTap =
        (*config_.shiftTapAction == SuzuriShiftTapAction::ToggleLatinMode ||
         *config_.shiftTapAction == SuzuriShiftTapAction::ToggleInputStyle);
    if (localShiftTap) {
        if (keyEvent.isRelease()) {
            if (state->shiftTapPending && rawSym == state->shiftTapSym) {
                state->shiftTapPending = false;
                state->shiftTapSym = FcitxKey_None;
                handleShiftTapAction(ic);
                keyEvent.filterAndAccept();
            }
            return;
        }
        if (isTrackedShiftSym(rawSym)) {
            state->shiftTapPending = true;
            state->shiftTapSym = rawSym;
            return;
        }
        // Any other key cancels pending standalone Shift tap
        state->shiftTapPending = false;
        state->shiftTapSym = FcitxKey_None;
    } else if (keyEvent.isRelease()) {
        return;
    }

    const uint32_t sym = static_cast<uint32_t>(rawSym);
    if (key.isModifier()) {
        return;
    }

    const auto states = key.states();
    const bool shift = states.test(fcitx::KeyState::Shift);
    const bool ctrl = states.test(fcitx::KeyState::Ctrl);
    const bool alt = states.test(fcitx::KeyState::Alt);
    const bool superKey = states.test(fcitx::KeyState::Super);

    std::string unicode;
    uint32_t cp = fcitx::Key::keySymToUnicode(rawSym);
    if (cp >= 0x20 && cp != 0x7F) {
        appendUtf8(unicode, cp);
    }

    ServerResponse resp;
    if (!client_.sendKey(sessionId(ic), sym, unicode, shift, ctrl, alt, superKey,
                         extractSurroundingLeft(ic), resp)) {
        return;
    }

    if (resp.handled) {
        keyEvent.filterAndAccept();
    }
    applyResponse(ic, resp);
}

void SuzuriEngine::applyResponse(fcitx::InputContext *ic, const ServerResponse &resp) {
    // #4 Commit undo / re-conversion: delete previously committed characters if client supports it
    if (resp.deleteSurroundingChars > 0 &&
        ic->capabilityFlags().test(fcitx::CapabilityFlag::SurroundingText)) {
        ic->deleteSurroundingText(-resp.deleteSurroundingChars,
                                  static_cast<unsigned int>(resp.deleteSurroundingChars));
    }

    if (!resp.commit.empty()) {
        ic->commitString(resp.commit);
    }

    auto &panel = ic->inputPanel();
    panel.reset();

    auto *state = ic->propertyFor(&factory_);
    if (!resp.modeLabel.empty() && state->modeLabel != resp.modeLabel) {
        state->modeLabel = resp.modeLabel;
        if (menuAction_) {
            menuAction_->setShortText(state->modeLabel);
        }
        ic->updateUserInterface(fcitx::UserInterfaceComponent::StatusArea);
    }

    if (!resp.preedit.empty()) {
        fcitx::Text preedit;
        for (const auto &sp : resp.preedit) {
            fcitx::TextFormatFlags flags = fcitx::TextFormatFlag::NoFlag;
            if (sp.style == "highlight") {
                flags = fcitx::TextFormatFlag::HighLight;
            } else if (sp.style == "underline") {
                flags = fcitx::TextFormatFlag::Underline;
            }
            preedit.append(sp.text, flags);
        }
        preedit.setCursor(resp.cursorPos);
        if (ic->capabilityFlags().test(fcitx::CapabilityFlag::Preedit)) {
            panel.setClientPreedit(preedit);
        } else {
            panel.setPreedit(preedit);
        }
    }

    if (!resp.auxUp.empty()) {
        panel.setAuxUp(fcitx::Text(resp.auxUp));
    }

    if (!resp.candidates.empty()) {
        auto candList = std::make_unique<fcitx::CommonCandidateList>();
        candList->setPageSize(std::max(1, static_cast<int>(resp.candidates.size())));
        candList->setLayoutHint(*config_.candidateLayout == SuzuriCandidateLayout::Horizontal
                                    ? fcitx::CandidateLayoutHint::Horizontal
                                    : fcitx::CandidateLayoutHint::Vertical);
        std::vector<std::string> labels;
        labels.reserve(resp.candidates.size());
        for (int i = 0; i < static_cast<int>(resp.candidates.size()); ++i) {
            candList->append<SuzuriCandidateWord>(this, i, resp.candidates[i]);
            labels.push_back(resp.candidates[i].label + ". ");
        }
        candList->setLabels(labels);
        if (resp.candCursor >= 0 && resp.candCursor < static_cast<int>(resp.candidates.size())) {
            candList->setGlobalCursorIndex(resp.candCursor);
        }
        panel.setCandidateList(std::move(candList));
    }

    ic->updatePreedit();
    ic->updateUserInterface(fcitx::UserInterfaceComponent::InputPanel);
}

} // namespace suzuri

FCITX_ADDON_FACTORY(suzuri::SuzuriEngineFactory)
