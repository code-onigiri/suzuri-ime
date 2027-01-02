#pragma once

#include "suzuri_client.h"

#include <fcitx-config/configuration.h>
#include <fcitx-config/enum.h>
#include <fcitx-config/iniparser.h>
#include <fcitx/action.h>
#include <fcitx/addonfactory.h>
#include <fcitx/addoninstance.h>
#include <fcitx/addonmanager.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputcontextproperty.h>
#include <fcitx/inputmethodengine.h>
#include <fcitx/instance.h>
#include <fcitx/menu.h>
#include <memory>
#include <vector>

namespace suzuri {

FCITX_CONFIG_ENUM(SuzuriInputStyle, SkkHybrid, Standard);
FCITX_CONFIG_ENUM(SuzuriInitialMode, Hiragana, Katakana, Latin, FullwidthLatin);
FCITX_CONFIG_ENUM(SuzuriShiftAction, StartConversion, DirectAscii, ToggleLatin);
FCITX_CONFIG_ENUM(SuzuriShiftTapAction, None, ToggleLatinMode, ToggleSuzuriAndJp, ToggleInputStyle);
FCITX_CONFIG_ENUM(SuzuriShiftTapSide, Both, LeftOnly, RightOnly);
FCITX_CONFIG_ENUM(SuzuriSelectKeys, Digits, HomeRow);
FCITX_CONFIG_ENUM(SuzuriPunctStyle, Jp, WideCommaPeriod, JpCommaWidePeriod, WideCommaJpPeriod);
FCITX_CONFIG_ENUM(SuzuriRomajiPreset, Standard, Azik);
FCITX_CONFIG_ENUM(SuzuriBilingualCasePolicy, PreserveTyped, PreferLower, PreferCapitalized);
FCITX_CONFIG_ENUM(SuzuriCandidateLayout, Vertical, Horizontal);

FCITX_CONFIGURATION(
    SuzuriConfig,
    // Input & Triggers
    fcitx::Option<SuzuriInputStyle> inputStyle{this, "InputStyle", "Input Style",
                                               SuzuriInputStyle::SkkHybrid};
    fcitx::Option<SuzuriInitialMode> initialMode{this, "InitialMode", "Initial Input Mode",
                                                 SuzuriInitialMode::Hiragana};
    fcitx::Option<SuzuriShiftAction> shiftAction{this, "ShiftAction", "Shift+Letter Action (SKK)",
                                                 SuzuriShiftAction::StartConversion};
    fcitx::Option<SuzuriShiftTapAction> shiftTapAction{
        this, "ShiftTapAction", "Single Shift Tap Action (ja/suzuri toggle)",
        SuzuriShiftTapAction::None};
    fcitx::Option<SuzuriShiftTapSide> shiftTapSide{this, "ShiftTapSide", "Single Shift Tap Side",
                                                   SuzuriShiftTapSide::Both};
    fcitx::Option<std::string> stickyShift{this, "StickyShift", "Sticky Shift Key (SKK)", ";"};
    fcitx::Option<bool> allowImplicitOkuri{this, "AllowImplicitOkuri", "Allow Implicit Okuri", true};
    fcitx::Option<bool> allowExplicitOkuri{this, "AllowExplicitOkuri", "Allow Explicit SKK Okuri",
                                           true};
    fcitx::Option<bool> skkAutoCommit{this, "SkkAutoCommit", "Auto-commit on Next Key (SKK)", true};
    fcitx::Option<bool> enterSendsNewline{this, "EnterSendsNewline",
                                          "Send Newline on Enter Commit", false};
    fcitx::Option<bool> spaceCyclesToRegister{
        this, "SpaceCyclesToRegister", "Enter User-Dict Registration Past Last Candidate", true};
    fcitx::Option<bool> resetModeOnFocusIn{this, "ResetModeOnFocusIn",
                                           "Reset Mode on Window Focus Switch", false};
    fcitx::Option<bool> enableLatinModeSwitch{
        this, "EnableLatinModeSwitch",
        "Enable Half/Fullwidth Latin Mode Switch Keys (OFF recommended for Bilingual)", false};

    // Bilingual, Script & Symbols
    fcitx::Option<bool> enableBilingualShift{
        this, "EnableBilingualShift", "Seamless English/Japanese in Shift Mode", true};
    fcitx::Option<SuzuriBilingualCasePolicy> bilingualCasePolicy{
        this, "BilingualCasePolicy", "Bilingual Case Policy",
        SuzuriBilingualCasePolicy::PreserveTyped};
    fcitx::Option<bool> includeFallbackEnglish{
        this, "IncludeFallbackEnglish", "Append English Fallback for Unknown Words", true};
    fcitx::Option<bool> enableDynamicDate{this, "EnableDynamicDate", "Dynamic Date/Time Candidates",
                                          true};
    fcitx::Option<bool> enableDynamicNumeric{this, "EnableDynamicNumeric",
                                             "Dynamic Numeric (#) Conversion", true};
    fcitx::Option<bool> enableEmojiCandidates{
        this, "EnableEmojiCandidates", "Show Emoji & Kaomoji Candidates in Conversion", true};
    fcitx::Option<bool> enableDynamicCompletion{
        this, "EnableDynamicCompletion", "Dynamic Prefix Completion on Tab (opt-in)", false};
    fcitx::Option<bool> enableZSymbols{this, "EnableZSymbols", "Enable z-prefix Symbols", true};
    fcitx::Option<SuzuriPunctStyle> punctStyle{this, "PunctStyle", "Punctuation Style",
                                               SuzuriPunctStyle::Jp};
    fcitx::Option<SuzuriRomajiPreset> romajiPreset{this, "RomajiPreset", "Romaji Preset (opt-in)",
                                                   SuzuriRomajiPreset::Standard};

    // Display & Learning
    fcitx::Option<SuzuriSelectKeys> selectKeys{this, "SelectKeys", "Candidate Select Keys",
                                               SuzuriSelectKeys::Digits};
    fcitx::Option<std::string> customSelectChars{
        this, "CustomSelectChars", "Custom Candidate Select Chars (overrides SelectKeys)", ""};
    fcitx::Option<int, fcitx::IntConstrain> pageSize{
        this, "PageSize", "Candidates per Page", 9, fcitx::IntConstrain(1, 9)};
    fcitx::Option<SuzuriCandidateLayout> candidateLayout{this, "CandidateLayout",
                                                         "Candidate List Layout",
                                                         SuzuriCandidateLayout::Vertical};
    fcitx::Option<bool> showAnnotations{this, "ShowAnnotations", "Show Annotations", true};
    fcitx::Option<bool> showSkkMarkers{this, "ShowSkkMarkers", "Show ▽/▼ Markers", true};
    fcitx::Option<bool> enableHistoryLearning{this, "EnableHistoryLearning",
                                              "Learn & Persist MRU/Corrections", true};
    fcitx::Option<std::string> mruWeight{this, "MruWeight", "MRU Weight (0.0-1.5)", "0.20"};
    fcitx::Option<std::string> correctionWeight{this, "CorrectionWeight",
                                                "Correction Memory Weight (0.0-5.0)", "3.50"};

    // Daemon
    fcitx::Option<bool> enableDebugLog{this, "EnableDebugLog",
                                      "Log IME input locally (excludes password/sensitive fields)", false};
    fcitx::Option<bool> autoStartServer{this, "AutoStartServer",
                                        "Auto-start suzuri-server if not running", true};
    fcitx::Option<std::string> serverCommand{this, "ServerCommand", "Server Command",
                                             "suzuri-server"};);

class SuzuriState : public fcitx::InputContextProperty {
public:
    std::string modeLabel = "あ";
    bool shiftTapPending = false;
    fcitx::KeySym shiftTapSym = FcitxKey_None;
};

class SuzuriEngine : public fcitx::InputMethodEngineV2 {
public:
    explicit SuzuriEngine(fcitx::Instance *instance);
    ~SuzuriEngine() override = default;

    void activate(const fcitx::InputMethodEntry &entry,
                  fcitx::InputContextEvent &event) override;
    void deactivate(const fcitx::InputMethodEntry &entry,
                    fcitx::InputContextEvent &event) override;
    void keyEvent(const fcitx::InputMethodEntry &entry, fcitx::KeyEvent &keyEvent) override;
    void reset(const fcitx::InputMethodEntry &entry, fcitx::InputContextEvent &event) override;

    std::string subModeLabelImpl(const fcitx::InputMethodEntry &entry,
                                 fcitx::InputContext &inputContext) override;

    const fcitx::Configuration *getConfig() const override { return &config_; }
    void setConfig(const fcitx::RawConfig &config) override;
    void reloadConfig() override;

    void applyResponse(fcitx::InputContext *ic, const ServerResponse &resp);
    void selectCandidate(fcitx::InputContext *ic, int index);

private:
    static uint64_t sessionId(fcitx::InputContext *ic);
    static std::string extractSurroundingLeft(fcitx::InputContext *ic);
    bool isTrackedShiftSym(fcitx::KeySym sym) const;
    void handleGlobalKeyEvent(fcitx::KeyEvent &keyEvent);
    void handleShiftTapAction(fcitx::InputContext *ic);
    void pushConfigToServer();
    void initMenuActions();

    fcitx::Instance *instance_;
    SuzuriConfig config_;
    SuzuriClient client_;
    fcitx::FactoryFor<SuzuriState> factory_;
    std::unique_ptr<fcitx::HandlerTableEntry<fcitx::EventHandler>> globalKeyWatcher_;

    std::unique_ptr<fcitx::SimpleAction> menuAction_;
    std::unique_ptr<fcitx::Menu> menu_;
    std::vector<std::unique_ptr<fcitx::SimpleAction>> subActions_;
};

class SuzuriEngineFactory : public fcitx::AddonFactory {
public:
    fcitx::AddonInstance *create(fcitx::AddonManager *manager) override {
        return new SuzuriEngine(manager->instance());
    }
};

} // namespace suzuri
