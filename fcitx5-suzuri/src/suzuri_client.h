#pragma once

#include <cstdint>
#include <string>
#include <vector>

namespace suzuri {

struct PreeditSpan {
    std::string text;
    std::string style; // "normal", "underline", "highlight"
};

struct CandidateItem {
    std::string surface;
    std::string annotation;
    std::string label;
};

struct ServerResponse {
    bool ok = false;
    bool handled = false;
    std::string commit;
    int deleteSurroundingChars = 0;
    int cursorPos = 0;
    std::vector<PreeditSpan> preedit;
    std::vector<CandidateItem> candidates;
    int candCursor = 0;
    int totalCandidates = 0;
    std::string modeLabel;
    std::string auxUp;
};

struct ClientConfigPayload {
    std::string style = "skk_hybrid";
    std::string stickyShift = ";";
    int pageSize = 9;
    bool showAnnotations = true;
    std::string selectKeys = "digits";
    std::string punctStyle = "jp";
    std::string romajiPreset = "standard";
    bool dynamicCompletion = false;
    bool bilingualShift = true;
};

class SuzuriClient {
public:
    SuzuriClient();
    ~SuzuriClient();

    void setAutoStart(bool enabled, std::string serverCommand);
    void closeConnection();

    bool sendKey(uint64_t sid, uint32_t sym, const std::string &unicode, bool shift, bool ctrl,
                 bool alt, bool superKey, const std::string &surroundingLeft,
                 ServerResponse &out);

    bool sendSelect(uint64_t sid, int index, ServerResponse &out);
    bool sendFocusIn(uint64_t sid, const std::string &surroundingLeft, std::string &modeLabelOut);
    bool sendFocusOut(uint64_t sid);
    bool sendReset(uint64_t sid);
    bool sendConfig(const ClientConfigPayload &cfg);
    bool sendSetStyle(uint64_t sid, const std::string &style, std::string &modeLabelOut);
    bool sendSetMode(uint64_t sid, const std::string &mode, std::string &modeLabelOut);
    bool sendReloadDict();

private:
    std::string resolveSocketPath() const;
    bool ensureConnected();
    bool trySpawnServer();
    bool roundTrip(const std::string &jsonLine, std::string &replyLine);
    static bool parseServerResponse(const std::string &line, ServerResponse &out);

    int fd_ = -1;
    bool autoStart_ = true;
    std::string serverCmd_ = "suzuri-server";
    std::string readBuf_;
    int64_t lastSpawnAttemptMs_ = 0;
};

} // namespace suzuri
