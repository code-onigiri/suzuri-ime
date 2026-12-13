#pragma once

#include "suzuri_client.h"

#include <fcitx-config/configuration.h>
#include <fcitx-config/enum.h>
#include <fcitx-config/iniparser.h>
#include <fcitx/addonfactory.h>
#include <fcitx/addoninstance.h>
#include <fcitx/addonmanager.h>
#include <fcitx/inputcontext.h>
#include <fcitx/inputcontextproperty.h>
#include <fcitx/inputmethodengine.h>
#include <fcitx/instance.h>

namespace suzuri {

FCITX_CONFIG_ENUM(SuzuriInputStyle, SkkHybrid, Standard);

FCITX_CONFIGURATION(
    SuzuriConfig,
    fcitx::Option<SuzuriInputStyle> inputStyle{this, "InputStyle", "Input Style (入力スタイル)",
                                               SuzuriInputStyle::SkkHybrid};
    fcitx::Option<std::string> stickyShift{this, "StickyShift", "Sticky Shift Key (SKK)", ";"};
    fcitx::Option<int, fcitx::IntConstrain> pageSize{
        this, "PageSize", "Candidates per Page", 9, fcitx::IntConstrain(1, 9)};
    fcitx::Option<bool> showAnnotations{this, "ShowAnnotations", "Show Annotations (注釈表示)",
                                        true};
    fcitx::Option<bool> autoStartServer{this, "AutoStartServer",
                                        "Auto-start suzuri-server if not running", true};
    fcitx::Option<std::string> serverCommand{this, "ServerCommand", "Server Command",
                                             "suzuri-server"};);

class SuzuriState : public fcitx::InputContextProperty {
public:
    std::string modeLabel = "あ";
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
    void pushConfigToServer();

    fcitx::Instance *instance_;
    SuzuriConfig config_;
    SuzuriClient client_;
    fcitx::FactoryFor<SuzuriState> factory_;
};

class SuzuriEngineFactory : public fcitx::AddonFactory {
public:
    fcitx::AddonInstance *create(fcitx::AddonManager *manager) override {
        return new SuzuriEngine(manager->instance());
    }
};

} // namespace suzuri
