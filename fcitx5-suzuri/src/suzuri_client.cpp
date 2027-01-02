#include "suzuri_client.h"
#include "json_lite.h"

#include <chrono>
#include <cstdlib>
#include <cstring>
#include <sstream>
#include <sys/socket.h>
#include <sys/time.h>
#include <sys/un.h>
#include <thread>
#include <unistd.h>
#include <vector>

namespace suzuri {

namespace {

int64_t nowMs() {
    using namespace std::chrono;
    return duration_cast<milliseconds>(steady_clock::now().time_since_epoch()).count();
}

} // namespace

SuzuriClient::SuzuriClient() = default;

SuzuriClient::~SuzuriClient() { closeConnection(); }

void SuzuriClient::setAutoStart(bool enabled, std::string serverCommand) {
    autoStart_ = enabled;
    if (!serverCommand.empty()) {
        serverCmd_ = std::move(serverCommand);
    }
}

void SuzuriClient::closeConnection() {
    if (fd_ >= 0) {
        ::close(fd_);
        fd_ = -1;
    }
    readBuf_.clear();
}

std::string SuzuriClient::resolveSocketPath() const {
    if (const char *envSock = std::getenv("SUZURI_IME_SOCKET"); envSock && *envSock) {
        return envSock;
    }
    if (const char *rt = std::getenv("XDG_RUNTIME_DIR"); rt && *rt) {
        return std::string(rt) + "/suzuri-ime.sock";
    }
    return "/tmp/suzuri-ime-" + std::to_string(static_cast<unsigned long>(::getuid())) +
           "/suzuri-ime.sock";
}

bool SuzuriClient::trySpawnServer() {
    if (!autoStart_ || serverCmd_.empty()) {
        return false;
    }
    // Parse whitespace-separated argv directly (never invoke `/bin/sh -c`!)
    // so crafted `ServerCommand` entries cannot execute shell metacharacters.
    std::vector<std::string> tokens;
    {
        std::istringstream iss(serverCmd_);
        std::string tok;
        while (iss >> tok) {
            for (unsigned char c : tok) {
                if (c < 0x20 || c == 0x7f) {
                    return false;
                }
            }
            tokens.push_back(std::move(tok));
        }
    }
    if (tokens.empty()) {
        return false;
    }

    const int64_t now = nowMs();
    if (now - lastSpawnAttemptMs_ < 5000) {
        return false;
    }
    lastSpawnAttemptMs_ = now;

    pid_t pid = ::fork();
    if (pid == 0) {
        ::setsid();
        pid_t pid2 = ::fork();
        if (pid2 == 0) {
            std::vector<char *> argv;
            argv.reserve(tokens.size() + 1);
            for (auto &t : tokens) {
                argv.push_back(t.data());
            }
            argv.push_back(nullptr);
            ::execvp(argv[0], argv.data());
            ::_exit(127);
        }
        ::_exit(0);
    }
    return pid > 0;
}

bool SuzuriClient::ensureConnected() {
    if (fd_ >= 0) {
        return true;
    }
    const std::string sockPath = resolveSocketPath();
    auto connectOnce = [&]() -> bool {
        int fd = ::socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
        if (fd < 0) {
            return false;
        }
        struct timeval tv;
        tv.tv_sec = 0;
        tv.tv_usec = 500000;
        ::setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
        ::setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv));

        struct sockaddr_un addr;
        std::memset(&addr, 0, sizeof(addr));
        addr.sun_family = AF_UNIX;
        if (sockPath.size() >= sizeof(addr.sun_path)) {
            ::close(fd);
            return false;
        }
        std::strncpy(addr.sun_path, sockPath.c_str(), sizeof(addr.sun_path) - 1);
        if (::connect(fd, reinterpret_cast<struct sockaddr *>(&addr), sizeof(addr)) == 0) {
            fd_ = fd;
            readBuf_.clear();
            return true;
        }
        ::close(fd);
        return false;
    };

    if (connectOnce()) {
        return true;
    }
    if (trySpawnServer()) {
        for (int attempt = 0; attempt < 15; ++attempt) {
            std::this_thread::sleep_for(std::chrono::milliseconds(50));
            if (connectOnce()) {
                return true;
            }
        }
    }
    return false;
}

bool SuzuriClient::roundTrip(const std::string &jsonLine, std::string &replyLine) {
    for (int attempt = 0; attempt < 2; ++attempt) {
        if (!ensureConnected()) {
            return false;
        }
        std::string wire = jsonLine;
        wire.push_back('\n');

        size_t sent = 0;
        bool writeOk = true;
        while (sent < wire.size()) {
            ssize_t n = ::send(fd_, wire.data() + sent, wire.size() - sent, MSG_NOSIGNAL);
            if (n <= 0) {
                writeOk = false;
                break;
            }
            sent += static_cast<size_t>(n);
        }
        if (!writeOk) {
            closeConnection();
            continue;
        }

        while (true) {
            auto nl = readBuf_.find('\n');
            if (nl != std::string::npos) {
                replyLine = readBuf_.substr(0, nl);
                readBuf_.erase(0, nl + 1);
                return true;
            }
            char tmp[2048];
            ssize_t n = ::recv(fd_, tmp, sizeof(tmp), 0);
            if (n <= 0) {
                closeConnection();
                break;
            }
            readBuf_.append(tmp, static_cast<size_t>(n));
            if (readBuf_.size() > 1024 * 1024) {
                closeConnection();
                return false;
            }
        }
    }
    return false;
}

bool SuzuriClient::parseServerResponse(const std::string &line, ServerResponse &out) {
    out = ServerResponse{};
    JsonScanner sc(line);
    if (!sc.consume('{')) {
        return false;
    }
    if (sc.consume('}')) {
        return true;
    }
    while (true) {
        std::string key;
        if (!sc.parseString(key) || !sc.consume(':')) {
            return false;
        }
        if (key == "ok") {
            if (!sc.parseBool(out.ok)) return false;
        } else if (key == "handled") {
            if (!sc.parseBool(out.handled)) return false;
        } else if (key == "commit") {
            if (!sc.parseString(out.commit)) return false;
        } else if (key == "delete_surrounding_chars") {
            int64_t v = 0;
            if (!sc.parseInt(v)) return false;
            out.deleteSurroundingChars = static_cast<int>(v);
        } else if (key == "cursor_pos") {
            int64_t v = 0;
            if (!sc.parseInt(v)) return false;
            out.cursorPos = static_cast<int>(v);
        } else if (key == "cand_cursor") {
            int64_t v = 0;
            if (!sc.parseInt(v)) return false;
            out.candCursor = static_cast<int>(v);
        } else if (key == "total_candidates") {
            int64_t v = 0;
            if (!sc.parseInt(v)) return false;
            out.totalCandidates = static_cast<int>(v);
        } else if (key == "mode_label") {
            if (!sc.parseString(out.modeLabel)) return false;
        } else if (key == "aux_up") {
            if (!sc.parseString(out.auxUp)) return false;
        } else if (key == "preedit") {
            if (!sc.consume('[')) return false;
            if (!sc.consume(']')) {
                while (true) {
                    PreeditSpan sp;
                    if (!sc.consume('{')) return false;
                    if (!sc.consume('}')) {
                        while (true) {
                            std::string pk;
                            if (!sc.parseString(pk) || !sc.consume(':')) return false;
                            if (pk == "text") {
                                if (!sc.parseString(sp.text)) return false;
                            } else if (pk == "style") {
                                if (!sc.parseString(sp.style)) return false;
                            } else {
                                if (!sc.skipValue()) return false;
                            }
                            if (sc.consume('}')) break;
                            if (!sc.consume(',')) return false;
                        }
                    }
                    out.preedit.push_back(std::move(sp));
                    if (sc.consume(']')) break;
                    if (!sc.consume(',')) return false;
                }
            }
        } else if (key == "candidates") {
            if (!sc.consume('[')) return false;
            if (!sc.consume(']')) {
                while (true) {
                    CandidateItem ci;
                    if (!sc.consume('{')) return false;
                    if (!sc.consume('}')) {
                        while (true) {
                            std::string ck;
                            if (!sc.parseString(ck) || !sc.consume(':')) return false;
                            if (ck == "surface") {
                                if (!sc.parseString(ci.surface)) return false;
                            } else if (ck == "annotation") {
                                if (!sc.parseString(ci.annotation)) return false;
                            } else if (ck == "label") {
                                if (!sc.parseString(ci.label)) return false;
                            } else {
                                if (!sc.skipValue()) return false;
                            }
                            if (sc.consume('}')) break;
                            if (!sc.consume(',')) return false;
                        }
                    }
                    out.candidates.push_back(std::move(ci));
                    if (sc.consume(']')) break;
                    if (!sc.consume(',')) return false;
                }
            }
        } else {
            if (!sc.skipValue()) return false;
        }

        if (sc.consume('}')) {
            return true;
        }
        if (!sc.consume(',')) {
            return false;
        }
    }
}

bool SuzuriClient::sendKey(uint64_t sid, uint32_t sym, const std::string &unicode, bool shift,
                           bool ctrl, bool alt, bool superKey, const std::string &surroundingLeft,
                           ServerResponse &out) {
    std::ostringstream os;
    os << "{\"op\":\"key\",\"sid\":" << sid << ",\"sym\":" << sym << ",\"unicode\":\""
       << jsonEscape(unicode) << "\",\"shift\":" << (shift ? "true" : "false")
       << ",\"ctrl\":" << (ctrl ? "true" : "false") << ",\"alt\":" << (alt ? "true" : "false")
       << ",\"super\":" << (superKey ? "true" : "false");
    if (!surroundingLeft.empty()) {
        os << ",\"surrounding\":\"" << jsonEscape(surroundingLeft) << "\"";
    }
    os << "}";

    std::string reply;
    if (!roundTrip(os.str(), reply)) {
        return false;
    }
    return parseServerResponse(reply, out) && out.ok;
}

bool SuzuriClient::sendSelect(uint64_t sid, int index, ServerResponse &out) {
    std::ostringstream os;
    os << "{\"op\":\"select\",\"sid\":" << sid << ",\"index\":" << index << "}";
    std::string reply;
    if (!roundTrip(os.str(), reply)) {
        return false;
    }
    return parseServerResponse(reply, out) && out.ok;
}

bool SuzuriClient::sendFocusIn(uint64_t sid, const std::string &surroundingLeft,
                               bool sensitive, std::string &modeLabelOut) {
    std::ostringstream os;
    os << "{\"op\":\"focus_in\",\"sid\":" << sid;
    if (sensitive) {
        os << ",\"sensitive\":true";
    } else if (!surroundingLeft.empty()) {
        os << ",\"surrounding\":\"" << jsonEscape(surroundingLeft) << "\"";
    }
    os << "}";
    std::string reply;
    if (!roundTrip(os.str(), reply)) {
        return false;
    }
    ServerResponse resp;
    if (parseServerResponse(reply, resp) && resp.ok) {
        modeLabelOut = resp.modeLabel;
        return true;
    }
    return false;
}

bool SuzuriClient::sendFocusOut(uint64_t sid) {
    std::ostringstream os;
    os << "{\"op\":\"focus_out\",\"sid\":" << sid << "}";
    std::string reply;
    return roundTrip(os.str(), reply);
}

bool SuzuriClient::sendReset(uint64_t sid) {
    std::ostringstream os;
    os << "{\"op\":\"reset\",\"sid\":" << sid << "}";
    std::string reply;
    return roundTrip(os.str(), reply);
}

bool SuzuriClient::sendConfig(const ClientConfigPayload &cfg) {
    auto bstr = [](bool b) { return b ? "true" : "false"; };
    std::ostringstream os;
    os << "{\"op\":\"config\",\"style\":\"" << jsonEscape(cfg.style)
       << "\",\"initial_mode\":\"" << jsonEscape(cfg.initialMode)
       << "\",\"shift_action\":\"" << jsonEscape(cfg.shiftAction)
       << "\",\"sticky_shift\":\"" << jsonEscape(cfg.stickyShift)
       << "\",\"allow_implicit_okuri\":" << bstr(cfg.allowImplicitOkuri)
       << ",\"allow_explicit_okuri\":" << bstr(cfg.allowExplicitOkuri)
       << ",\"skk_auto_commit\":" << bstr(cfg.skkAutoCommit)
       << ",\"enter_sends_newline\":" << bstr(cfg.enterSendsNewline)
       << ",\"space_cycles_to_register\":" << bstr(cfg.spaceCyclesToRegister)
       << ",\"show_skk_markers\":" << bstr(cfg.showSkkMarkers)
       << ",\"page_size\":" << cfg.pageSize
       << ",\"show_annotations\":" << bstr(cfg.showAnnotations)
       << ",\"select_keys\":\"" << jsonEscape(cfg.selectKeys)
       << "\",\"custom_select_chars\":\"" << jsonEscape(cfg.customSelectChars)
       << "\",\"punct_style\":\"" << jsonEscape(cfg.punctStyle)
       << "\",\"enable_z_symbols\":" << bstr(cfg.enableZSymbols)
       << ",\"romaji_preset\":\"" << jsonEscape(cfg.romajiPreset)
       << "\",\"dynamic_completion\":" << bstr(cfg.dynamicCompletion)
       << ",\"bilingual_shift\":" << bstr(cfg.bilingualShift)
       << ",\"bilingual_case_policy\":\"" << jsonEscape(cfg.bilingualCasePolicy)
       << "\",\"include_fallback_english\":" << bstr(cfg.includeFallbackEnglish)
       << ",\"enable_dynamic_date\":" << bstr(cfg.enableDynamicDate)
       << ",\"enable_dynamic_numeric\":" << bstr(cfg.enableDynamicNumeric)
       << ",\"enable_emoji_candidates\":" << bstr(cfg.enableEmojiCandidates)
       << ",\"enable_history_learning\":" << bstr(cfg.enableHistoryLearning)
       << ",\"enable_debug_log\":" << bstr(cfg.enableDebugLog)
       << ",\"reset_mode_on_focus_in\":" << bstr(cfg.resetModeOnFocusIn)
       << ",\"enable_latin_mode_switch\":" << bstr(cfg.enableLatinModeSwitch)
       << ",\"mru_weight\":" << cfg.mruWeight
       << ",\"correction_weight\":" << cfg.correctionWeight << "}";
    std::string reply;
    return roundTrip(os.str(), reply);
}

bool SuzuriClient::sendToggleLatin(uint64_t sid, std::string &modeLabelOut) {
    std::ostringstream os;
    os << "{\"op\":\"toggle_latin\",\"sid\":" << sid << "}";
    std::string reply;
    if (!roundTrip(os.str(), reply)) {
        return false;
    }
    ServerResponse resp;
    if (parseServerResponse(reply, resp) && resp.ok) {
        modeLabelOut = resp.modeLabel;
        return true;
    }
    return false;
}

bool SuzuriClient::sendSetStyle(uint64_t sid, const std::string &style,
                                std::string &modeLabelOut) {
    std::ostringstream os;
    os << "{\"op\":\"set_style\",\"sid\":" << sid << ",\"style\":\"" << jsonEscape(style) << "\"}";
    std::string reply;
    if (!roundTrip(os.str(), reply)) {
        return false;
    }
    ServerResponse resp;
    if (parseServerResponse(reply, resp) && resp.ok) {
        modeLabelOut = resp.modeLabel;
        return true;
    }
    return false;
}

bool SuzuriClient::sendSetMode(uint64_t sid, const std::string &mode, std::string &modeLabelOut) {
    std::ostringstream os;
    os << "{\"op\":\"set_mode\",\"sid\":" << sid << ",\"mode\":\"" << jsonEscape(mode) << "\"}";
    std::string reply;
    if (!roundTrip(os.str(), reply)) {
        return false;
    }
    ServerResponse resp;
    if (parseServerResponse(reply, resp) && resp.ok) {
        modeLabelOut = resp.modeLabel;
        return true;
    }
    return false;
}

bool SuzuriClient::sendReloadDict() {
    std::string reply;
    return roundTrip("{\"op\":\"reload_dict\"}", reply);
}

} // namespace suzuri
