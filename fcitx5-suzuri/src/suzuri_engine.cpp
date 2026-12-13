#include "suzuri_engine.h"
#include "json_lite.h"

#include <fcitx-utils/key.h>
#include <fcitx-utils/utf8.h>
#include <fcitx/candidatelist.h>
#include <fcitx/inputpanel.h>
#include <fcitx/surroundingtext.h>
#include <fcitx/text.h>

namespace suzuri {

namespace {

class SuzuriCandidateWord : public fcitx::CandidateWord {
public:
    SuzuriCandidateWord(SuzuriEngine *engine, int index, const CandidateItem &item)
        : engine_(engine), index_(index) {
        fcitx::Text text(item.surface);
        setText(text);
        if (!item.annotation.empty()) {
            setComment(fcitx::Text(item.annotation));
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
    reloadConfig();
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
    // `cursor` is in UTF-8 characters (code points) in Fcitx5 SurroundingText.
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
    const std::string style =
        (*config_.inputStyle == SuzuriInputStyle::Standard) ? "standard" : "skk_hybrid";
    client_.sendConfig(style, *config_.stickyShift, *config_.pageSize, *config_.showAnnotations);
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
    if (keyEvent.isRelease()) {
        return;
    }
    const auto key = keyEvent.rawKey();
    const uint32_t sym = static_cast<uint32_t>(key.sym());
    // Ignore pure modifier key presses
    if (key.isModifier()) {
        return;
    }

    const auto states = key.states();
    const bool shift = states.test(fcitx::KeyState::Shift);
    const bool ctrl = states.test(fcitx::KeyState::Ctrl);
    const bool alt = states.test(fcitx::KeyState::Alt);
    const bool superKey = states.test(fcitx::KeyState::Super);

    std::string unicode;
    uint32_t cp = fcitx::Key::keySymToUnicode(key.sym());
    if (cp >= 0x20 && cp != 0x7F) {
        appendUtf8(unicode, cp);
    }

    auto *ic = keyEvent.inputContext();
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
    if (!resp.commit.empty()) {
        ic->commitString(resp.commit);
    }

    auto &panel = ic->inputPanel();
    panel.reset();

    // Update mode label if changed
    auto *state = ic->propertyFor(&factory_);
    if (!resp.modeLabel.empty() && state->modeLabel != resp.modeLabel) {
        state->modeLabel = resp.modeLabel;
        ic->updateUserInterface(fcitx::UserInterfaceComponent::StatusArea);
    }

    // Build preedit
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

    // Aux up text (pagination or registration prompt)
    if (!resp.auxUp.empty()) {
        panel.setAuxUp(fcitx::Text(resp.auxUp));
    }

    // Candidate list
    if (!resp.candidates.empty()) {
        auto candList = std::make_unique<fcitx::CommonCandidateList>();
        candList->setPageSize(std::max(1, static_cast<int>(resp.candidates.size())));
        candList->setLayoutHint(fcitx::CandidateLayoutHint::Vertical);
        for (int i = 0; i < static_cast<int>(resp.candidates.size()); ++i) {
            candList->append<SuzuriCandidateWord>(this, i, resp.candidates[i]);
        }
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
