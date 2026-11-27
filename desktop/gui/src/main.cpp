// forge-desktop: lore-forge's tray application.
//
// A UHDK window drawn with Dear ImGui, a tray icon, and a connection to forge-service, which
// does the actual work through liblore. Closing the window hides it to the tray when there is
// one; the tray's Quit ends the GUI, and the service keeps running.
//
//   forge-desktop            open the window
//   forge-desktop --hidden   start in the tray
//   forge-desktop --test     against a private service in a temporary directory: connect,
//                            draw, stop that service, and exit 0 once it has answered
//   --service PATH           the forge-service to start (default: the one beside this program)
//   --liblore=PATH           the liblore that service loads (default: beside the service)
//   --config-from FILE       with --test: the private service's desktop.toml; the test then
//                            syncs the first workspace and waits for it and its explorer data
//   --screenshot FILE        with --test: write the final frame as a PNG
//   --tab files|graph|tree|changes|locks   the explorer tab to open on
//   forge-desktop --licenses print the licences of what is compiled in
#define UHDK_ENABLE_OPENGL
#include "uhdk.h"

#include "backends/imgui_impl_opengl3.h"
#include "imgui.h"
#include "imgui_impl_uhdk.h"
#include "explorer.hpp"
#include "json.hpp"
#include "model.hpp"
#include "png.hpp"
#include "platform.hpp"
#include "service_client.hpp"
#include "theme.hpp"

#include <cctype>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <functional>
#include <map>
#include <memory>
#include <string>
#include <vector>

extern const char kFontLicense[], kImguiLicense[], kUhdkLicense[], kGladLicense[];

namespace {

uhdk_text Text(const std::string &text) {
    return {text.c_str(), text.size()};
}

bool Check(uhdk_status status, const char *operation) {
    if (status == UHDK_STATUS_OK)
        return true;
    const uhdk_text message = uhdk_status_message(status);
    std::fprintf(stderr, "forge-desktop: %s: %.*s\n", operation, int(message.len), message.ptr);
    return false;
}

enum : uhdk_request_tag { kClipboardTag = 1, kOpenUrlTag = 2, kOpenFolderTag = 3, kCloneFolderTag = 4 };
enum : uint64_t { kMenuOpen = 1, kMenuSyncAll = 2 };

std::string Q(const std::string &text) {
    return json::Quote(text);
}

// The native path of a file a dialog returned, as UTF-8.
std::string NativePath(uhdk_file *file) {
    uint64_t len = 0;
    if (uhdk_file_copy_representation(file, UHDK_FILE_NATIVE_PATH, nullptr, 0, &len) != UHDK_STATUS_OK)
        return {};
    std::vector<uint8_t> bytes(len);
    if (uhdk_file_copy_representation(file, UHDK_FILE_NATIVE_PATH, bytes.data(), len, &len) != UHDK_STATUS_OK)
        return {};
#if defined(_WIN32)
    // UTF-16LE to UTF-8.
    std::string out;
    for (size_t i = 0; i + 1 < bytes.size(); i += 2) {
        uint32_t c = bytes[i] | (uint32_t(bytes[i + 1]) << 8);
        if (c >= 0xD800 && c < 0xDC00 && i + 3 < bytes.size()) {
            uint32_t low = bytes[i + 2] | (uint32_t(bytes[i + 3]) << 8);
            c = 0x10000 + ((c - 0xD800) << 10) + (low - 0xDC00);
            i += 2;
        }
        if (c < 0x80) {
            out += char(c);
        } else if (c < 0x800) {
            out += char(0xC0 | (c >> 6));
            out += char(0x80 | (c & 0x3F));
        } else if (c < 0x10000) {
            out += char(0xE0 | (c >> 12));
            out += char(0x80 | ((c >> 6) & 0x3F));
            out += char(0x80 | (c & 0x3F));
        } else {
            out += char(0xF0 | (c >> 18));
            out += char(0x80 | ((c >> 12) & 0x3F));
            out += char(0x80 | ((c >> 6) & 0x3F));
            out += char(0x80 | (c & 0x3F));
        }
    }
    return out;
#else
    return std::string(bytes.begin(), bytes.end());
#endif
}

std::string HomeDir() {
    const char *home = std::getenv("HOME");
    if (!home || !*home)
        home = std::getenv("USERPROFILE");
    return home ? home : "";
}

// The repository URL's base, `lore://host:port`.
std::string RemoteBase(const std::string &url) {
    size_t scheme = url.find("://");
    if (scheme == std::string::npos)
        return url;
    size_t slash = url.find('/', scheme + 3);
    return slash == std::string::npos ? url : url.substr(0, slash);
}

// The host of a URL such as `lores://host:41337/a/b` or `oidc+https://host`, lower-cased.
std::string HostOf(const std::string &url) {
    size_t scheme = url.find("://");
    std::string rest = scheme == std::string::npos ? url : url.substr(scheme + 3);
    rest = rest.substr(0, rest.find('/'));
    if (rest.size() && rest[0] == '[')
        rest = rest.substr(0, rest.find(']') + 1);
    else
        rest = rest.substr(0, rest.find(':'));
    for (char &c : rest)
        c = char(std::tolower((unsigned char)c));
    return rest;
}

// The Lore remote for what someone typed as a server: `lore.example.com`, `host:port`, the
// forge's `https://` address or a `lores://` remote, with or without a repository after it.
// Lore's port is 41337 unless given. Loopback hosts get `lore://`, as lore-forge's pages do;
// everywhere else `lores://`, which checks the certificate. Empty when it is not an address.
std::string NormalizeServer(const std::string &typed) {
    size_t begin = typed.find_first_not_of(" \t\r\n"), end = typed.find_last_not_of(" \t\r\n");
    if (begin == std::string::npos)
        return {};
    std::string text = typed.substr(begin, end - begin + 1);
    std::string scheme;
    size_t sep = text.find("://");
    if (sep != std::string::npos) {
        scheme = text.substr(0, sep);
        for (char &c : scheme)
            c = char(std::tolower((unsigned char)c));
        text = text.substr(sep + 3);
    }
    std::string authority = text.substr(0, text.find('/'));
    if (authority.empty() || authority.find_first_of(" @?#") != std::string::npos)
        return {};
    // The forge's web address names the host, not Lore's port.
    bool web = scheme == "http" || scheme == "https";
    if (!scheme.empty() && !web && scheme != "lore" && scheme != "lores")
        return {};
    std::string host = HostOf(authority), port;
    if (host.empty())
        return {};
    size_t host_end = authority[0] == '[' ? authority.find(']') + 1 : authority.find(':');
    if (!web && host_end != std::string::npos && host_end < authority.size() && authority[host_end] == ':')
        port = authority.substr(host_end + 1);
    if (port.empty())
        port = "41337";
    if (port.find_first_not_of("0123456789") != std::string::npos)
        return {};
    bool loopback = host == "localhost" || host == "127.0.0.1" || host == "[::1]";
    if (scheme.empty() || web)
        scheme = loopback ? "lore" : "lores";
    std::string shown = authority[0] == '[' ? authority.substr(0, host_end) : host;
    return scheme + "://" + shown + ":" + port;
}

// NormalizeServer's cases, checked by --test.
bool NormalizeServerWorks() {
    const char *cases[][2] = {
        {"lore.example.com", "lores://lore.example.com:41337"},
        {"  Lore.Example.com  ", "lores://lore.example.com:41337"},
        {"lore.example.com:5000", "lores://lore.example.com:5000"},
        {"https://lore.example.com/alice/demo", "lores://lore.example.com:41337"},
        {"https://lore.example.com:8443", "lores://lore.example.com:41337"},
        {"lores://lore.example.com:41337/alice/demo", "lores://lore.example.com:41337"},
        {"lore://lore.example.com", "lore://lore.example.com:41337"},
        {"localhost:42337", "lore://localhost:42337"},
        {"http://127.0.0.1:18081", "lore://127.0.0.1:41337"},
        {"[::1]:9", "lore://[::1]:9"},
        {"", ""},
        {"ftp://host", ""},
        {"host:port", ""},
        {"user@host", ""},
    };
    bool ok = true;
    for (const auto &c : cases) {
        std::string got = NormalizeServer(c[0]);
        if (got != c[1]) {
            std::fprintf(stderr, "forge-desktop: --test: server \"%s\" gave \"%s\", not \"%s\"\n", c[0], got.c_str(), c[1]);
            ok = false;
        }
    }
    return ok;
}

// The transfer text on the workspace bar.
bool TransferTextWorks() {
    model::Transfer up;
    up.up = true;
    up.bytes_done = uint64_t(5) << 29; // 2.5 GB
    up.bytes_total = uint64_t(6) << 30;
    up.rate = 40 << 20;
    up.elapsed_ms = 140'400;
    model::Transfer down;
    down.bytes_done = 812'000;
    down.elapsed_ms = 1'560;
    down.rate = 812'000 / 1.56;
    model::Transfer starting = down;
    starting.rate = -1;
    std::pair<std::string, std::string> cases[] = {
        {model::DescribeRunning(up), "UP 40.0 MB/s  2.5 GB of 6.0 GB  1m 30s left"},
        {model::DescribeFinished(up), "pushed 2.5 GB in 2m 20s, 40.0 MB/s"},
        {model::DescribeRunning(starting), "DOWN ...  793.0 KB"},
        {model::DescribeFinished(down), "fetched 793.0 KB in 1.6s, 508.3 KB/s"},
        {model::Bytes(17), "17 B"},
        {model::Duration(7500), "2h 05m"},
    };
    bool ok = true;
    for (const auto &[got, want] : cases)
        if (got != want) {
            std::fprintf(stderr, "forge-desktop: --test: transfer text \"%s\", not \"%s\"\n", got.c_str(), want.c_str());
            ok = false;
        }
    return ok;
}

// A sign-in in progress or just finished.
struct LoginState {
    std::string remote, url, code, phase, message;
};

using Handler = std::function<void(const json::Value &result, const json::Value &error)>;

class App : public ExplorerHost {
  public:
    App(bool test, std::string screenshot, const std::string &tab) : test_(test), screenshot_(std::move(screenshot)) {
        explorer_.SetTab(tab);
        test_tab_ = tab;
    }

    bool Run(bool start_hidden);

    // ExplorerHost: for the selected workspace.
    void LoadHistory() override;
    void LoadDir(const std::string &dir) override;
    void LoadRevision(const std::string &signature) override;
    void LoadFileHistory(const std::string &path) override;
    void LoadChanges() override;
    void LoadLocks() override;
    void Refresh() override;
    void Sync() override;
    void Submit(const std::string &message, const std::vector<std::string> &paths, bool keep_locks) override;
    void SignIn() override;
    void Lock(const std::vector<std::string> &paths) override;
    void Unlock(const std::vector<std::string> &paths, bool force) override;
    void SetAutosync(const std::string &autosync, uint64_t interval_s) override;
    void SetLockOnEdit(bool on) override;

  private:
    bool Initialize();
    void Shutdown();
    void CreateTray();
    void UpdateTray();
    void HandleEvent(const uhdk_event &event);
    void HandleRequestDone(const uhdk_request_result &result);
    void HandleIncoming();
    void HandleMessage(const json::Value &message);
    void SetWorkspaces(const json::Value &list);
    void Draw(const uhdk_window_metrics &metrics);
    void DrawHeader();
    void DrawLogin();
    void DrawSidebar();
    void DrawAdd();
    void DrawFooter();
    void DrawNotices();
    void Settings(const std::string &fields);
    const model::Workspace *SelectedWorkspace() const;
    model::Repo &RepoOf(const std::string &id) { return repos_[id]; }
    void Call(const std::string &method, const std::string &params, Handler handler = nullptr);
    void SyncAll();
    void StartLogin(const std::string &remote);
    void ListRepositories();
    void ConnectServer();
    bool SignedInTo(const std::string &remote) const;
    void LoadServer();
    void SaveServer();
    void ChooseFolder(uhdk_request_tag tag, const char *title);
    void OpenUrl(const std::string &url);
    void Show();
    bool Connected() const { return client_ && client_->GetState() == ServiceClient::State::Connected && greeted_; }
    void TestStep();

    bool test_;
    uhdk_session *session_ = nullptr;
    uhdk_window *window_ = nullptr;
    GladGLContext gl_ = {};
    uhdk_tray *tray_ = nullptr;
    uhdk_menu *tray_menu_ = nullptr;
    bool tray_available_ = false;
    bool hide_when_tray_ready_ = false;
    bool platform_ready_ = false, renderer_ready_ = false;
    bool quitting_ = false;
    int redraw_frames_ = 2;
    theme::Fonts fonts_;

    platform::ServicePaths paths_;
    std::unique_ptr<ServiceClient> client_;
    bool greeted_ = false;
    std::string service_name_;
    std::string liblore_, liblore_error_;
    std::vector<std::string> accounts_; // "alice at localhost:18081"
    std::string error_;
    std::vector<std::string> notices_; // from the service, newest last
    std::map<uint64_t, Handler> pending_;
    std::vector<model::Workspace> workspaces_;
    std::map<std::string, model::Repo> repos_;
    bool have_status_ = false;
    std::string selected_workspace_;
    Explorer explorer_;
    LoginState login_;

    // The ADD panel.
    bool adding_ = false;
    // The Lore server to sign in to and clone from, as `lores://host:port`: asked for on first
    // run, kept in `server` beside the service's settings, and empty until chosen.
    std::string server_;
    char server_input_[256] = {};
    bool editing_server_ = false;
    bool focus_server_ = true;
    bool list_after_login_ = false;
    std::vector<std::string> signed_in_hosts_;
    char clone_into_[1024] = {};
    std::vector<std::pair<std::string, std::string>> repositories_; // name, id
    std::string repositories_note_;
    std::string chosen_repository_;

    std::string tray_tooltip_;
    bool tray_sync_enabled_ = false;
    bool test_drawn_ = false;
    bool test_sync_sent_ = false;
    bool test_sync_done_ = false;
    bool test_failed_ = false;
    std::string test_tab_;
    int test_settled_frames_ = 0;
    std::string screenshot_;

    void Screenshot(const uhdk_window_metrics &metrics);
};

bool App::Initialize() {
    window_ = uhdk_get_window(session_);
    gl_ = *uhdk_get_gl(session_);

    std::vector<uint8_t> icon = theme::AppIcon(128);
    uhdk_image image = {sizeof(uhdk_image), 128, 128, 0, {icon.data(), icon.size()}};
    if (uhdk_has_capability(session_, UHDK_CAP_APP_ICON))
        Check(uhdk_set_icon(session_, &image), "set app icon");

    IMGUI_CHECKVERSION();
    ImGui::CreateContext();
    ImGuiIO &io = ImGui::GetIO();
    io.ConfigFlags |= ImGuiConfigFlags_NavEnableKeyboard;
    io.IniFilename = nullptr;
    theme::Apply();
    fonts_ = theme::LoadFonts();
    platform_ready_ = ImGui_ImplUHDK_Init(session_, kClipboardTag);
    if (!platform_ready_)
        return false;
    renderer_ready_ = ImGui_ImplOpenGL3_Init("#version 330 core");
    if (!renderer_ready_)
        return false;

    std::string error;
    if (!platform::GetServicePaths(paths_, error)) {
        error_ = error;
        return true;
    }
    LoadServer();
    uhdk_session *session = session_;
    client_ = std::make_unique<ServiceClient>(paths_, [session] { uhdk_wake(session); });
    client_->Start();
    return true;
}

void App::Shutdown() {
    client_.reset();
    if (tray_)
        Check(uhdk_tray_destroy(tray_), "destroy tray");
    if (tray_menu_)
        uhdk_menu_release(tray_menu_);
    if (renderer_ready_)
        ImGui_ImplOpenGL3_Shutdown();
    if (platform_ready_)
        ImGui_ImplUHDK_Shutdown();
    if (ImGui::GetCurrentContext())
        ImGui::DestroyContext();
}

void App::CreateTray() {
    if (!uhdk_has_capability(session_, UHDK_CAP_TRAY))
        return;
    uhdk_menu_item items[] = {
        {kMenuOpen, {"Open", 4}, 0, 0, 0, 0, nullptr},
        {kMenuSyncAll, {"Sync all", 8}, UHDK_MENU_DISABLED, 0, 0, 0, nullptr},
        {0, {nullptr, 0}, UHDK_MENU_SEPARATOR, 0, 0, 0, nullptr},
        {0, {"Quit", 4}, 0, UHDK_MENU_ROLE_QUIT, 0, 0, nullptr},
    };
    if (!Check(uhdk_menu_create(session_, items, 4, &tray_menu_), "create tray menu"))
        return;
    UpdateTray();
}

// Creates the tray item or refreshes its tooltip and menu. Between frames only.
void App::UpdateTray() {
    if (!tray_menu_)
        return;
    std::string tooltip = "lore-forge: ";
    if (!Connected()) {
        tooltip += "offline";
    } else {
        int syncing = 0;
        for (const auto &w : workspaces_)
            syncing += w.state == "syncing";
        tooltip += syncing ? "syncing " + std::to_string(syncing) + "/" + std::to_string(workspaces_.size())
                           : std::to_string(workspaces_.size()) + " workspaces";
        // Warnings and notices need the user; say the newest.
        for (const auto &w : workspaces_)
            if (!w.warning.empty())
                tooltip += "\n" + w.name + ": " + w.warning;
        if (!notices_.empty())
            tooltip += "\n" + notices_.back();
    }
    bool sync_enabled = Connected() && !workspaces_.empty();
    if (tray_ && tooltip == tray_tooltip_ && sync_enabled == tray_sync_enabled_)
        return;
    if (sync_enabled != tray_sync_enabled_ || !tray_) {
        Check(uhdk_menu_set_item_flags(tray_menu_, kMenuSyncAll, sync_enabled ? 0 : UHDK_MENU_DISABLED),
              "update tray menu");
        tray_sync_enabled_ = sync_enabled;
    }
    tray_tooltip_ = tooltip;

#if defined(__APPLE__)
    const bool template_image = true;
    const unsigned size = 36;
#else
    const bool template_image = false;
    const unsigned size = 32;
#endif
    static std::vector<uint8_t> pixels = theme::TrayIcon(size, template_image);
    uhdk_tray_desc desc = {};
    desc.struct_size = sizeof desc;
    desc.template_image = template_image;
    desc.id = {"lore-forge", 10};
    desc.title = {"lore-forge", 10};
    desc.tooltip = Text(tray_tooltip_);
    desc.icon = {sizeof(uhdk_image), size, size, 0, {pixels.data(), pixels.size()}};
    desc.menu = tray_menu_;
    if (tray_) {
        Check(uhdk_tray_update(tray_, &desc), "update tray");
    } else if (Check(uhdk_tray_create(session_, &desc, &tray_), "create tray")) {
        uhdk_tray_state state = {};
        state.struct_size = sizeof state;
        if (uhdk_tray_get_state(tray_, &state) == UHDK_STATUS_OK)
            tray_available_ = state.available;
    }
}

void App::Show() {
    Check(uhdk_window_set_visible(window_, UHDK_TRUE), "show window");
    Check(uhdk_window_request_focus(window_), "focus window");
    redraw_frames_ = 2;
}

void App::Call(const std::string &method, const std::string &params, Handler handler) {
    if (!client_)
        return;
    uint64_t id = client_->Call(method, params);
    if (handler)
        pending_[id] = std::move(handler);
}

void App::SyncAll() {
    if (!Connected())
        return;
    for (const auto &w : workspaces_)
        if (w.state != "syncing" && w.signed_in)
            Call("sync_now", "{\"workspace\":" + Q(w.id) + "}");
}

void App::OpenUrl(const std::string &url) {
    Check(uhdk_shell_open_url_async(session_, Text(url), kOpenUrlTag), "open url");
}

void App::ChooseFolder(uhdk_request_tag tag, const char *title) {
    uhdk_file_dialog_desc desc = {};
    desc.struct_size = sizeof desc;
    desc.kind = UHDK_DIALOG_OPEN_DIRECTORY;
    desc.parent = window_;
    desc.title = {title, std::strlen(title)};
    desc.accept_label = {"Choose", 6};
    if (!Check(uhdk_file_dialog_show_async(session_, &desc, tag), "folder dialog"))
        error_ = "cannot show a folder dialog here; type the path";
}

// ---- ExplorerHost

void App::LoadHistory() {
    const model::Workspace *w = SelectedWorkspace();
    if (!w)
        return;
    std::string id = w->id;
    model::Repo &repo = RepoOf(id);
    repo.history = model::Load::Loading;
    unsigned generation = repo.generation;
    Call("history", "{\"workspace\":" + Q(id) + "}", [this, id, generation](const json::Value &result, const json::Value &error) {
        model::Repo &repo = RepoOf(id);
        if (repo.generation != generation)
            return;
        if (error.is_object()) {
            repo.history = model::Load::Failed;
            repo.history_error = error["message"].str();
            return;
        }
        repo.branches = model::ParseBranches(result["branches"]);
        repo.revisions = model::ParseRevisions(result["revisions"]);
        repo.history = model::Load::Ready;
    });
}

void App::LoadDir(const std::string &dir) {
    const model::Workspace *w = SelectedWorkspace();
    if (!w)
        return;
    std::string id = w->id;
    model::Repo &repo = RepoOf(id);
    repo.dir_state[dir] = model::Load::Loading;
    unsigned generation = repo.generation;
    Call("files", "{\"workspace\":" + Q(id) + ",\"path\":" + Q(dir) + "}",
         [this, id, dir, generation](const json::Value &result, const json::Value &error) {
             model::Repo &repo = RepoOf(id);
             if (repo.generation != generation)
                 return;
             if (error.is_object()) {
                 repo.dir_state[dir] = model::Load::Failed;
                 repo.dir_errors[dir] = error["message"].str();
                 return;
             }
             repo.dirs[dir] = model::ParseEntries(result["entries"]);
             repo.dir_state[dir] = model::Load::Ready;
         });
}

void App::LoadRevision(const std::string &signature) {
    const model::Workspace *w = SelectedWorkspace();
    if (!w || signature.empty())
        return;
    std::string id = w->id;
    RepoOf(id).revisions_loading.insert(signature);
    Call("revision", "{\"workspace\":" + Q(id) + ",\"signature\":" + Q(signature) + "}",
         [this, id, signature](const json::Value &result, const json::Value &error) {
             model::Repo &repo = RepoOf(id);
             repo.revisions_loading.erase(signature);
             // A revision's changes never change; keep them across resets.
             repo.revision_changes[signature] = error.is_object() ? std::vector<model::Change>{}
                                                                  : model::ParseChanges(result["changes"]);
         });
}

void App::LoadFileHistory(const std::string &path) {
    const model::Workspace *w = SelectedWorkspace();
    if (!w)
        return;
    std::string id = w->id;
    model::Repo &repo = RepoOf(id);
    repo.file_history_loading.insert(path);
    unsigned generation = repo.generation;
    Call("file_history", "{\"workspace\":" + Q(id) + ",\"path\":" + Q(path) + "}",
         [this, id, path, generation](const json::Value &result, const json::Value &error) {
             model::Repo &repo = RepoOf(id);
             if (repo.generation != generation)
                 return;
             repo.file_history_loading.erase(path);
             repo.file_history[path] = error.is_object() ? std::vector<model::Revision>{}
                                                         : model::ParseRevisions(result["revisions"]);
         });
}

void App::LoadChanges() {
    const model::Workspace *w = SelectedWorkspace();
    if (!w)
        return;
    std::string id = w->id;
    RepoOf(id).changes_state = model::Load::Loading;
    Call("changes", "{\"workspace\":" + Q(id) + "}", [this, id](const json::Value &result, const json::Value &error) {
        model::Repo &repo = RepoOf(id);
        if (error.is_object()) {
            repo.changes_state = model::Load::Failed;
            error_ = error["message"].str();
            return;
        }
        repo.changes = model::ParseChanges(result["changes"]);
        repo.changes_state = model::Load::Ready;
    });
}

void App::LoadLocks() {
    const model::Workspace *w = SelectedWorkspace();
    if (!w)
        return;
    std::string id = w->id;
    model::Repo &repo = RepoOf(id);
    repo.locks_state = model::Load::Loading;
    unsigned generation = repo.generation;
    Call("locks", "{\"workspace\":" + Q(id) + "}", [this, id, generation](const json::Value &result, const json::Value &error) {
        model::Repo &repo = RepoOf(id);
        if (repo.generation != generation) {
            if (repo.locks_state == model::Load::Loading)
                repo.locks_state = model::Load::None;
            return;
        }
        if (error.is_object()) {
            repo.locks_state = model::Load::Failed;
            repo.locks_error = error["message"].str();
            return;
        }
        repo.locks = model::ParseLocks(result["locks"]);
        repo.locks_branch = result["branch"].str();
        repo.locks_state = model::Load::Ready;
    });
}

static std::string List(const std::vector<std::string> &paths) {
    std::string list = "[";
    for (size_t i = 0; i < paths.size(); ++i)
        list += (i ? "," : "") + json::Quote(paths[i]);
    return list + "]";
}

void App::Lock(const std::vector<std::string> &paths) {
    const model::Workspace *w = SelectedWorkspace();
    if (!w || paths.empty())
        return;
    std::string id = w->id;
    Call("lock", "{\"workspace\":" + Q(id) + ",\"paths\":" + List(paths) + "}",
         [this, id](const json::Value &, const json::Value &error) {
             if (error.is_object())
                 error_ = error["message"].str();
             RepoOf(id).ResetLocks();
         });
}

void App::Unlock(const std::vector<std::string> &paths, bool force) {
    const model::Workspace *w = SelectedWorkspace();
    if (!w || paths.empty())
        return;
    std::string id = w->id;
    Call("unlock",
         "{\"workspace\":" + Q(id) + ",\"paths\":" + List(paths) + ",\"force\":" + (force ? "true" : "false") + "}",
         [this, id](const json::Value &, const json::Value &error) {
             if (error.is_object())
                 error_ = error["message"].str();
             RepoOf(id).ResetLocks();
         });
}

void App::Settings(const std::string &fields) {
    const model::Workspace *w = SelectedWorkspace();
    if (!w)
        return;
    Call("workspace_settings", "{\"workspace\":" + Q(w->id) + "," + fields + "}",
         [this](const json::Value &, const json::Value &error) {
             if (error.is_object())
                 error_ = error["message"].str();
         });
}

void App::SetAutosync(const std::string &autosync, uint64_t interval_s) {
    Settings("\"autosync\":" + Q(autosync) + ",\"interval_s\":" + std::to_string(interval_s));
}

void App::SetLockOnEdit(bool on) {
    Settings(std::string("\"lock_on_edit\":") + (on ? "true" : "false"));
}

void App::Refresh() {
    const model::Workspace *w = SelectedWorkspace();
    if (!w)
        return;
    RepoOf(w->id).Reset();
    Call("refresh", "{\"workspace\":" + Q(w->id) + "}");
}

void App::Sync() {
    if (const model::Workspace *w = SelectedWorkspace())
        Call("sync_now", "{\"workspace\":" + Q(w->id) + "}");
}

void App::Submit(const std::string &message, const std::vector<std::string> &paths, bool keep_locks) {
    const model::Workspace *w = SelectedWorkspace();
    if (!w)
        return;
    Call("submit", "{\"workspace\":" + Q(w->id) + ",\"message\":" + Q(message) + ",\"paths\":" + List(paths) +
                       ",\"keep_locks\":" + (keep_locks ? "true" : "false") + "}",
         [this](const json::Value &, const json::Value &error) {
             if (error.is_object())
                 error_ = error["message"].str();
         });
}

void App::SignIn() {
    if (const model::Workspace *w = SelectedWorkspace())
        StartLogin(RemoteBase(w->remote));
}

void App::StartLogin(const std::string &remote) {
    if (remote.empty())
        return;
    login_ = {remote, "", "", "starting", ""};
    Call("login", "{\"remote\":" + Q(remote) + "}");
}

void App::ListRepositories() {
    repositories_.clear();
    chosen_repository_.clear();
    repositories_note_ = "reading";
    std::string remote = server_;
    if (remote.empty())
        return;
    Call("repositories", "{\"remote\":" + Q(remote) + "}", [this](const json::Value &result, const json::Value &error) {
        if (error.is_object()) {
            repositories_note_ = error["message"].str();
            return;
        }
        for (const auto &item : result["repositories"].items())
            repositories_.push_back({item["name"].str(), item["id"].str()});
        repositories_note_ = repositories_.empty() ? "no repositories you can read" : "";
    });
}

// Uses the server typed into the ADD panel: signs in to it unless already signed in there,
// then lists its repositories.
void App::ConnectServer() {
    std::string remote = NormalizeServer(server_input_);
    if (remote.empty()) {
        error_ = std::string("not a server address: ") + server_input_ + " (try lore.example.com)";
        return;
    }
    error_.clear();
    bool changed = remote != server_;
    server_ = remote;
    editing_server_ = false;
    SaveServer();
    if (changed) {
        repositories_.clear();
        chosen_repository_.clear();
        repositories_note_.clear();
    }
    if (SignedInTo(server_)) {
        ListRepositories();
    } else {
        list_after_login_ = true;
        StartLogin(server_);
    }
}

// Whether a sign-in is kept for `remote`. Lore keys sign-ins by the forge's address, which
// lore-forge serves under the same host name as Lore.
bool App::SignedInTo(const std::string &remote) const {
    std::string host = HostOf(remote);
    for (const auto &signed_in : signed_in_hosts_)
        if (signed_in == host)
            return true;
    return false;
}

void App::LoadServer() {
    if (paths_.config_dir.empty())
        return;
    std::ifstream in(paths_.config_dir + "/server");
    std::string line;
    if (in && std::getline(in, line))
        server_ = NormalizeServer(line);
}

void App::SaveServer() {
    if (paths_.config_dir.empty())
        return;
    std::string path = paths_.config_dir + "/server";
    std::ofstream out(path + ".partial", std::ios::trunc);
    out << server_ << "\n";
    out.close();
#if defined(_WIN32)
    std::remove(path.c_str()); // rename does not replace a file there
#endif
    if (!out || std::rename((path + ".partial").c_str(), path.c_str()) != 0)
        std::fprintf(stderr, "forge-desktop: could not save the server to %s\n", path.c_str());
}

// ---- Events

void App::HandleEvent(const uhdk_event &event) {
    if (platform_ready_)
        ImGui_ImplUHDK_ProcessEvent(&event);
    switch (event.type) {
    case UHDK_EVENT_QUIT_REQUESTED:
        quitting_ = true;
        uhdk_quit(session_);
        break;
    case UHDK_EVENT_WINDOW_CLOSE_REQUESTED:
        if (tray_available_ && !test_)
            Check(uhdk_window_set_visible(window_, UHDK_FALSE), "hide window");
        else {
            quitting_ = true;
            uhdk_quit(session_);
        }
        break;
    case UHDK_EVENT_TRAY_ACTIVATE:
        Show();
        break;
    case UHDK_EVENT_TRAY_STATE: {
        const auto *state = static_cast<const uhdk_tray_state_event *>(event.data);
        tray_available_ = state->state.available;
        if (!tray_available_)
            Show(); // Never leave the window hidden with no way back.
        break;
    }
    case UHDK_EVENT_MENU_COMMAND: {
        const auto *command = static_cast<const uhdk_menu_event *>(event.data);
        if (command->command_id == kMenuOpen)
            Show();
        else if (command->command_id == kMenuSyncAll)
            SyncAll();
        break;
    }
    case UHDK_EVENT_REQUEST_DONE:
        HandleRequestDone(*static_cast<const uhdk_request_result *>(event.data));
        redraw_frames_ = 2;
        break;
    case UHDK_EVENT_WAKE:
        break;
    default:
        redraw_frames_ = 2;
        break;
    }
}

void App::HandleRequestDone(const uhdk_request_result &result) {
    if (result.tag != kOpenFolderTag && result.tag != kCloneFolderTag)
        return;
    if (result.status != UHDK_STATUS_OK || !result.data)
        return; // cancelled
    const auto *files = static_cast<const uhdk_file_list *>(result.data);
    if (!files->len)
        return;
    std::string path = NativePath(files->ptr[0]);
    if (path.empty())
        return;
    if (result.tag == kOpenFolderTag) {
        Call("workspace_add", "{\"path\":" + Q(path) + "}", [this](const json::Value &result, const json::Value &error) {
            if (error.is_object()) {
                error_ = error["message"].str();
                return;
            }
            selected_workspace_ = result["id"].str();
            adding_ = false;
        });
    } else {
        std::string name = chosen_repository_.substr(chosen_repository_.rfind('/') + 1);
        std::snprintf(clone_into_, sizeof clone_into_, "%s/%s", path.c_str(), name.c_str());
    }
}

void App::HandleIncoming() {
    if (!client_)
        return;
    for (auto &incoming : client_->Drain()) {
        redraw_frames_ = 2;
        switch (incoming.kind) {
        case ServiceClient::Incoming::Kind::Connected:
            greeted_ = false;
            break;
        case ServiceClient::Incoming::Kind::Disconnected:
            if (incoming.detail != "connection closed")
                error_ = "lost the service: " + incoming.detail;
            greeted_ = false;
            have_status_ = false;
            pending_.clear();
            for (auto &w : workspaces_)
                w.state = "unknown";
            for (auto &[id, repo] : repos_)
                repo.Reset();
            break;
        case ServiceClient::Incoming::Kind::Message:
            HandleMessage(incoming.message);
            break;
        }
    }
}

// New workspace state: a workspace that moved has its repository read again.
void App::SetWorkspaces(const json::Value &list) {
    std::vector<model::Workspace> next = model::ParseWorkspaces(list, workspaces_);
    for (const auto &w : next) {
        for (const auto &old : workspaces_)
            if (old.id == w.id && (old.signature != w.signature || old.branch != w.branch || old.changes != w.changes ||
                                   old.ahead != w.ahead || (old.state == "syncing" && w.state != "syncing")))
                RepoOf(w.id).Reset();
    }
    workspaces_ = std::move(next);
}

void App::HandleMessage(const json::Value &message) {
    const std::string &method = message["method"].str();
    if (!method.empty()) {
        const json::Value &params = message["params"];
        if (method == "workspaces") {
            SetWorkspaces(params);
        } else if (method == "activity") {
            for (auto &w : workspaces_)
                if (w.id == params["workspace"].str()) {
                    w.activity.kind = params["kind"].str();
                    w.activity.phase = params["phase"].str();
                    w.activity.message = params["message"].str();
                    w.activity.progress = float(params["progress"].num(-1));
                    w.activity.transfer = model::ParseTransfer(params["transfer"]);
                    bool done = w.activity.phase == "finished";
                    if (done && w.activity.transfer.Any()) {
                        w.activity.last = w.activity.transfer;
                        w.activity.last_kind = w.activity.kind;
                    }
                    if (w.activity.phase == "failed")
                        error_ = w.name + ": " + w.activity.message;
                    if (done && w.activity.kind == "submit" && w.id == selected_workspace_) {
                        explorer_.ClearMessage();
                        RepoOf(w.id).unchecked.clear();
                    }
                    if (done || w.activity.phase == "failed")
                        RepoOf(w.id).Reset();
                    // The test's sync only brings the workspace up to date; one Lore refuses (local
                    // edits overlapping remote ones, say) leaves a state still worth drawing.
                    if (test_ && w.activity.kind == "sync" && (done || w.activity.phase == "failed")) {
                        test_sync_done_ = true;
                        if (!done)
                            std::fprintf(stderr, "forge-desktop: --test: sync failed, going on: %s\n",
                                         w.activity.message.c_str());
                    }
                }
        } else if (method == "locks") {
            RepoOf(params["workspace"].str()).ResetLocks();
        } else if (method == "notice") {
            std::string where;
            for (const auto &w : workspaces_)
                if (w.id == params["workspace"].str())
                    where = w.name + ": ";
            notices_.push_back(where + params["message"].str());
            if (notices_.size() > 4)
                notices_.erase(notices_.begin());
        } else if (method == "login") {
            login_.remote = params["remote"].str();
            login_.phase = params["phase"].str();
            login_.message = params["message"].str();
            if (login_.phase == "waiting") {
                bool first = login_.url.empty();
                login_.url = params["url"].str();
                login_.code = params["code"].str();
                if (first && !login_.url.empty())
                    OpenUrl(login_.url);
            } else if (login_.phase == "failed") {
                error_ = "sign-in failed: " + login_.message;
                login_ = {};
                list_after_login_ = false;
            } else if (login_.phase == "done") {
                Call("status", "{}");
                if (list_after_login_ && login_.remote == server_) {
                    list_after_login_ = false;
                    ListRepositories();
                }
            }
        }
        return;
    }
    const json::Value &id = message["id"];
    const json::Value &error = message["error"];
    if (id.is_number() && uint64_t(id.num()) == client_->HelloId()) {
        if (error.is_object()) {
            error_ = "service refused hello: " + error["message"].str();
        } else {
            greeted_ = true;
            error_.clear();
            service_name_ = message["result"]["service"].str() + "  pid " +
                            std::to_string(uint64_t(message["result"]["pid"].num()));
        }
        return;
    }
    if (id.is_number()) {
        auto handler = pending_.find(uint64_t(id.num()));
        if (handler != pending_.end()) {
            Handler run = std::move(handler->second);
            pending_.erase(handler);
            run(message["result"], error);
            return;
        }
    }
    if (error.is_object()) {
        error_ = error["message"].str();
        return;
    }
    const json::Value &result = message["result"];
    if (result.has("workspaces")) {
        SetWorkspaces(result["workspaces"]);
        have_status_ = true;
        const json::Value &liblore = result["liblore"];
        liblore_ = liblore["loaded"]["version"].str();
        liblore_error_ = liblore["missing"]["error"].str();
        accounts_.clear();
        signed_in_hosts_.clear();
        for (const auto &account : result["accounts"].items()) {
            std::string where = account["auth_url"].str();
            size_t scheme = where.find("://");
            if (scheme != std::string::npos)
                where = where.substr(scheme + 3);
            signed_in_hosts_.push_back(HostOf(account["auth_url"].str()));
            std::string name = account["name"].str();
            accounts_.push_back((name.empty() ? std::string("signed in") : name) + " at " + where);
        }
        // With no server chosen yet, the first workspace's is the one to clone from.
        if (server_.empty() && !workspaces_.empty() && !workspaces_[0].remote.empty()) {
            server_ = RemoteBase(workspaces_[0].remote);
            SaveServer();
        }
    }
}

void App::DrawHeader() {
    ImGui::PushFont(nullptr, fonts_.size * 2);
    theme::TextColoured(theme::kForge, "LORE-FORGE");
    ImGui::PopFont();

    const char *label = "CONNECTING";
    ImU32 colour = theme::kSpark;
    if (!client_) {
        label = "ERROR";
        colour = theme::kRed;
    } else {
        switch (client_->GetState()) {
        case ServiceClient::State::Connected:
            if (greeted_) {
                label = "ONLINE";
                colour = theme::kGreen;
            }
            break;
        case ServiceClient::State::StartingService:
            label = "STARTING";
            break;
        case ServiceClient::State::Unavailable:
            label = client_->AutoStart() ? "OFFLINE" : "STOPPED";
            colour = client_->AutoStart() ? theme::kRed : theme::kMuted;
            break;
        case ServiceClient::State::Connecting:
            break;
        }
    }
    // LED and state, right-aligned and centred on the title line.
    const ImVec2 title_min = ImGui::GetItemRectMin(), title_max = ImGui::GetItemRectMax();
    const ImVec2 after = ImGui::GetCursorScreenPos();
    const float gap = ImGui::GetStyle().ItemInnerSpacing.x;
    float width = 8 + gap + ImGui::CalcTextSize(label).x;
    float x = std::floor(ImGui::GetWindowPos().x + ImGui::GetContentRegionMax().x - width);
    float y = std::floor((title_min.y + title_max.y - ImGui::GetTextLineHeight()) / 2);
    ImGui::SetCursorScreenPos({x, y});
    theme::Led(colour);
    ImGui::SetCursorScreenPos({x + 8 + gap, y});
    theme::TextColoured(colour, label);
    ImGui::SetCursorScreenPos(after);

    theme::Rule();
}

static ImU32 StateColour(const std::string &state) {
    if (state == "syncing")
        return theme::kSpark;
    if (state == "idle")
        return theme::kGreen;
    if (state == "error")
        return theme::kRed;
    return theme::kRaised;
}

const model::Workspace *App::SelectedWorkspace() const {
    for (const auto &w : workspaces_)
        if (w.id == selected_workspace_)
            return &w;
    return workspaces_.empty() ? nullptr : &workspaces_.front();
}

// A sign-in waiting for approval in the browser: its code, and a way back to the page.
void App::DrawLogin() {
    if (login_.phase.empty())
        return;
    if (login_.phase == "done") {
        if (theme::Button("X"))
            login_ = {};
        ImGui::SameLine(0, 12);
        ImGui::AlignTextToFramePadding();
        std::string text = "signed in" + (login_.message.empty() ? std::string() : " as " + login_.message) + " at " +
                           login_.remote;
        theme::TextColoured(theme::kGreen, text.c_str());
        return;
    }
    if (theme::Button("X"))
        login_ = {};
    ImGui::SameLine(0, 12);
    ImGui::AlignTextToFramePadding();
    theme::TextColoured(theme::kSpark, "SIGN IN");
    ImGui::SameLine(0, 12);
    if (login_.url.empty()) {
        theme::TextColoured(theme::kMuted, ("asking " + login_.remote).c_str());
        return;
    }
    theme::TextColoured(theme::kMuted, "approve in the browser; code");
    ImGui::SameLine(0, 8);
    theme::Tag(login_.code.empty() ? "-" : login_.code.c_str(), theme::kSpark);
    ImGui::SameLine(0, 12);
    if (theme::Button("OPEN"))
        OpenUrl(login_.url);
    ImGui::SameLine(0, 12);
    if (theme::Button("COPY CODE", !login_.code.empty()))
        Check(uhdk_clipboard_write_text(session_, Text(login_.code)), "copy code");
}

void App::DrawSidebar() {
    theme::TextColoured(theme::kMuted, "WORKSPACES");
    const model::Workspace *selected = adding_ ? nullptr : SelectedWorkspace();
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, {0, 0});
    for (const auto &w : workspaces_) {
        ImGui::PushID(w.id.c_str());
        if (theme::Row("ws", selected == &w, 38)) {
            selected_workspace_ = w.id;
            adding_ = false;
        }
        ImVec2 p = ImGui::GetItemRectMin(), q = ImGui::GetItemRectMax();
        ImGui::GetWindowDrawList()->AddRectFilled({p.x + 8, p.y + 6}, {p.x + 16, p.y + 14}, StateColour(w.state));
        float right = q.x - 6;
        if (w.state == "syncing" && w.activity.progress >= 0) {
            char percent[8];
            std::snprintf(percent, sizeof percent, "%d%%", int(w.activity.progress * 100 + 0.5f));
            right -= ImGui::CalcTextSize(percent).x;
            theme::TextAt({right, p.y + 2}, theme::kSpark, percent);
            right -= 8;
        } else if (w.changes) {
            std::string count = std::to_string(w.changes);
            right -= ImGui::CalcTextSize(count.c_str()).x;
            theme::TextAt({right, p.y + 2}, theme::kSpark, count.c_str());
            right -= 8;
        }
        theme::TextAt({p.x + 24, p.y + 2}, theme::kPaper, w.name.c_str(), right);
        std::string where = w.branch.empty() ? w.path : w.branch + "  " + w.path;
        theme::TextAt({p.x + 24, p.y + 19}, theme::kMuted, where.c_str(), q.x - 6);
        ImGui::PopID();
    }
    ImGui::PopStyleVar();
    if (Connected() && have_status_ && workspaces_.empty())
        theme::TextColoured(theme::kMuted, "no workspaces");
    ImGui::Dummy({0, 4});
    if (theme::Button("ADD", Connected(), workspaces_.empty()))
        adding_ = true;
    if (selected && !adding_) {
        ImGui::SameLine(0, 12);
        if (theme::Button("FORGET", Connected() && selected->state != "syncing")) {
            std::string id = selected->id;
            Call("workspace_remove", "{\"workspace\":" + Q(id) + "}", [this, id](const json::Value &, const json::Value &error) {
                if (error.is_object())
                    error_ = error["message"].str();
                else
                    repos_.erase(id);
            });
        }
        if (ImGui::IsItemHovered())
            ImGui::SetTooltip("stop looking after this workspace; its files stay");
    }
    ImGui::Dummy({0, 8});
    if (selected && !adding_)
        explorer_.DrawBranches(RepoOf(selected->id));
}

// Adding a workspace: an existing working copy, or a clone of a repository on a server.
void App::DrawAdd() {
    ImGui::PushStyleColor(ImGuiCol_ChildBg, theme::kPanel);
    ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, {12, 10});
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, {8, 8});
    ImGui::BeginChild("add", {0, 0}, ImGuiChildFlags_Borders);
    theme::TextColoured(theme::kPaper, "ADD WORKSPACE");
    if (!workspaces_.empty()) {
        ImGui::SameLine(ImGui::GetContentRegionMax().x - theme::ButtonWidth("CLOSE"));
        if (theme::Button("CLOSE"))
            adding_ = false;
    }
    theme::Rule();

    const bool asking = server_.empty() || editing_server_;
    const bool signing_in = !login_.phase.empty() && login_.phase != "done";
    if (asking) {
        // First run, or CHANGE: which server, then sign-in and its repositories follow.
        theme::TextColoured(theme::kPaper, "Which Lore server do you work on?");
        theme::TextColoured(theme::kMuted, "Its address, as on the forge's pages: lore.example.com, or lores://host:port");
        ImGui::AlignTextToFramePadding();
        theme::TextColoured(theme::kMuted, "SERVER");
        ImGui::SameLine(80);
        ImGui::PushStyleColor(ImGuiCol_FrameBg, theme::kInk);
        ImGui::SetNextItemWidth(320);
        if (focus_server_ && Connected()) {
            ImGui::SetKeyboardFocusHere();
            focus_server_ = false;
        }
        bool enter = ImGui::InputTextWithHint("##server", "lore.example.com", server_input_, sizeof server_input_,
                                              ImGuiInputTextFlags_EnterReturnsTrue);
        ImGui::PopStyleColor();
        ImGui::SameLine(0, 12);
        bool can = Connected() && server_input_[0] && !signing_in;
        if ((theme::Button("CONNECT", can, true) || (enter && can)))
            ConnectServer();
        if (editing_server_) {
            ImGui::SameLine(0, 12);
            if (theme::Button("CANCEL"))
                editing_server_ = false;
        }
    } else {
        ImGui::AlignTextToFramePadding();
        theme::TextColoured(theme::kMuted, "SERVER");
        ImGui::SameLine(80);
        theme::TextColoured(theme::kPaper, server_.c_str());
        ImGui::SameLine(0, 12);
        bool signed_in = SignedInTo(server_);
        if (signing_in)
            theme::TextColoured(theme::kSpark, "signing in");
        else
            theme::TextColoured(signed_in ? theme::kGreen : theme::kMuted, signed_in ? "signed in" : "not signed in");
        ImGui::SameLine(0, 12);
        if (theme::Button("CHANGE", !signing_in)) {
            std::snprintf(server_input_, sizeof server_input_, "%s", server_.c_str());
            editing_server_ = true;
            focus_server_ = true;
        }
        ImGui::SameLine(0, 12);
        if (theme::Button(signed_in ? "SIGN IN AGAIN" : "SIGN IN", Connected() && !signing_in)) {
            list_after_login_ = true;
            StartLogin(server_);
        }
        ImGui::SameLine(0, 12);
        if (theme::Button("LIST", Connected(), signed_in))
            ListRepositories();
        // Signed in already, as after a restart: show what there is without being asked.
        if (signed_in && Connected() && repositories_.empty() && repositories_note_.empty())
            ListRepositories();
    }
    theme::Rule();

    theme::TextColoured(theme::kMuted, "OPEN A WORKING COPY");
    if (theme::Button("CHOOSE FOLDER", Connected()))
        ChooseFolder(kOpenFolderTag, "Open a Lore working copy");
    theme::Rule();

    theme::TextColoured(theme::kMuted, server_.empty() ? "CLONE" : ("CLONE FROM " + HostOf(server_)).c_str());
    const float list_h = std::max(120.0f, ImGui::GetContentRegionAvail().y - 110);
    ImGui::PushStyleColor(ImGuiCol_ChildBg, theme::kInk);
    ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, {1, 1});
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, {0, 0});
    ImGui::BeginChild("repositories", {0, list_h}, ImGuiChildFlags_Borders);
    if (!repositories_note_.empty() || server_.empty()) {
        const char *note = repositories_note_.empty() ? "connect to a server above" : repositories_note_.c_str();
        ImVec2 p = ImGui::GetCursorScreenPos();
        ImGui::Dummy({0, 20});
        theme::TextAt({p.x + 8, p.y + 2}, theme::kMuted, note, p.x + ImGui::GetContentRegionAvail().x);
    }
    for (const auto &[name, id] : repositories_) {
        ImGui::PushID(id.c_str());
        if (theme::Row("repo", chosen_repository_ == name, 20)) {
            chosen_repository_ = name;
            std::string leaf = name.substr(name.rfind('/') + 1);
            std::string home = HomeDir();
            std::snprintf(clone_into_, sizeof clone_into_, "%s/lore/%s", home.c_str(), leaf.c_str());
        }
        ImVec2 p = ImGui::GetItemRectMin();
        theme::TextAt({p.x + 8, p.y + 2}, theme::kPaper, name.c_str(), ImGui::GetItemRectMax().x);
        ImGui::PopID();
    }
    ImGui::EndChild();
    ImGui::PopStyleVar(2);
    ImGui::PopStyleColor();

    ImGui::AlignTextToFramePadding();
    theme::TextColoured(theme::kMuted, "INTO");
    ImGui::SameLine(80);
    ImGui::PushStyleColor(ImGuiCol_FrameBg, theme::kInk);
    ImGui::SetNextItemWidth(std::max(200.0f, ImGui::GetContentRegionAvail().x - theme::ButtonWidth("CHOOSE") -
                                                 theme::ButtonWidth("CLONE") - 24));
    ImGui::InputText("##into", clone_into_, sizeof clone_into_);
    ImGui::PopStyleColor();
    ImGui::SameLine(0, 12);
    if (theme::Button("CHOOSE", !chosen_repository_.empty()))
        ChooseFolder(kCloneFolderTag, "Clone into a folder in");
    ImGui::SameLine(0, 12);
    if (theme::Button("CLONE", Connected() && !chosen_repository_.empty() && clone_into_[0], true)) {
        std::string url = server_ + "/" + chosen_repository_;
        Call("workspace_clone", "{\"url\":" + Q(url) + ",\"path\":" + Q(clone_into_) + "}",
             [this](const json::Value &result, const json::Value &error) {
                 if (error.is_object()) {
                     error_ = error["message"].str();
                     return;
                 }
                 selected_workspace_ = result["id"].str();
                 adding_ = false;
             });
    }
    ImGui::EndChild();
    ImGui::PopStyleVar(2);
    ImGui::PopStyleColor();
}

// Notices from the service, such as someone locking a file edited here, until dismissed.
void App::DrawNotices() {
    for (size_t i = 0; i < notices_.size(); ++i) {
        ImGui::PushID(int(i));
        bool dismiss = theme::Button("X");
        ImGui::SameLine(0, 12);
        ImGui::AlignTextToFramePadding();
        ImGui::PushStyleColor(ImGuiCol_Text, theme::kSpark);
        ImGui::TextWrapped("%s", notices_[i].c_str());
        ImGui::PopStyleColor();
        ImGui::PopID();
        if (dismiss) {
            notices_.erase(notices_.begin() + long(i));
            break;
        }
    }
}

void App::DrawFooter() {
    theme::Rule();
    std::vector<const char *> buttons;
    if (client_ && Connected())
        buttons.push_back("STOP SERVICE");
    else if (client_ && !client_->AutoStart())
        buttons.push_back("START SERVICE");
    if (tray_available_)
        buttons.push_back("HIDE");
    float buttons_w = 0;
    for (const char *b : buttons)
        buttons_w += theme::ButtonWidth(b) + (buttons_w > 0 ? 12 : 0);

    ImVec2 p = ImGui::GetCursorScreenPos();
    float right = p.x + ImGui::GetContentRegionAvail().x;
    std::string status;
    ImU32 colour = theme::kMuted;
    if (Connected()) {
        status = service_name_;
        if (!liblore_.empty())
            status += "  liblore " + liblore_;
        if (!liblore_error_.empty()) {
            status += "  no liblore: " + liblore_error_;
            colour = theme::kRed;
        }
        for (const auto &account : accounts_)
            status += "  " + account;
    } else {
        status = client_ ? (client_->Detail().empty() ? "looking for service" : client_->Detail()) : error_;
    }
    theme::TextAt({p.x, p.y + 4}, colour, status.c_str(), right - buttons_w - 12);
    ImGui::SetCursorScreenPos({right - buttons_w, p.y});
    for (size_t i = 0; i < buttons.size(); ++i) {
        if (i)
            ImGui::SameLine(0, 12);
        if (!theme::Button(buttons[i]))
            continue;
        if (!std::strcmp(buttons[i], "STOP SERVICE")) {
            client_->SetAutoStart(false);
            client_->Call("shutdown");
        } else if (!std::strcmp(buttons[i], "START SERVICE")) {
            client_->SetAutoStart(true);
        } else {
            Check(uhdk_window_set_visible(window_, UHDK_FALSE), "hide window");
        }
    }
    if (buttons.empty())
        ImGui::Dummy({0, ImGui::GetFrameHeight() + 2});
}

void App::Draw(const uhdk_window_metrics &metrics) {
    ImGui_ImplUHDK_NewFrame();
    ImGui_ImplOpenGL3_NewFrame();
    ImGui::NewFrame();

    const ImGuiViewport *viewport = ImGui::GetMainViewport();
    ImGui::SetNextWindowPos(viewport->WorkPos);
    ImGui::SetNextWindowSize(viewport->WorkSize);
    ImGui::Begin("main", nullptr,
                 ImGuiWindowFlags_NoDecoration | ImGuiWindowFlags_NoMove | ImGuiWindowFlags_NoSavedSettings |
                     ImGuiWindowFlags_NoBringToFrontOnFocus);
    DrawHeader();
    DrawLogin();

    if (!error_.empty()) {
        if (theme::Button("X"))
            error_.clear();
        ImGui::SameLine(0, 12);
        ImGui::AlignTextToFramePadding();
        ImGui::PushStyleColor(ImGuiCol_Text, theme::kRed);
        ImGui::TextWrapped("%s", error_.c_str());
        ImGui::PopStyleColor();
    }
    DrawNotices();

    // The footer: a rule, then one row of buttons with their shadow.
    const ImGuiStyle &style = ImGui::GetStyle();
    float footer = 2 + style.ItemSpacing.y + ImGui::GetFrameHeight() + 2 + style.ItemSpacing.y;
    ImGui::PushStyleColor(ImGuiCol_ChildBg, IM_COL32(0, 0, 0, 0));
    ImGui::BeginChild("sidebar", {240, -footer}, ImGuiChildFlags_None);
    DrawSidebar();
    ImGui::EndChild();
    ImGui::SameLine(0, 16);
    ImGui::BeginChild("explorer", {0, -footer}, ImGuiChildFlags_None);
    ImGui::PopStyleColor();
    const model::Workspace *w = SelectedWorkspace();
    if (adding_ || (!w && Connected() && have_status_))
        DrawAdd();
    else if (w)
        explorer_.Draw(*w, RepoOf(w->id), *this, Connected());
    ImGui::EndChild();

    DrawFooter();
    ImGui::End();
    ImGui::Render();

    gl_.BindFramebuffer(GL_FRAMEBUFFER, 0);
    gl_.Viewport(0, 0, GLsizei(metrics.framebuffer_width), GLsizei(metrics.framebuffer_height));
    gl_.Disable(GL_SCISSOR_TEST);
    const ImVec4 clear = theme::Vec(theme::kInk);
    gl_.ClearColor(clear.x, clear.y, clear.z, 1.0f);
    gl_.Clear(GL_COLOR_BUFFER_BIT);
    ImGui_ImplOpenGL3_RenderDrawData(ImGui::GetDrawData());
}

// --test: with workspaces, sync the first, then wait until the explorer has what it shows on
// the chosen tab. Without, an answered status is enough.
void App::TestStep() {
    if (!Connected() || !have_status_)
        return;
    bool ready = workspaces_.empty();
    if (!workspaces_.empty()) {
        const model::Workspace &w = workspaces_[0];
        if (!test_sync_sent_ && w.state != "unknown" && w.state != "syncing") {
            test_sync_sent_ = true;
            Call("sync_now", "{\"workspace\":" + Q(w.id) + "}", [this](const json::Value &, const json::Value &error) {
                if (error.is_object()) {
                    std::fprintf(stderr, "forge-desktop: --test: sync_now: %s\n", error["message"].str().c_str());
                    test_failed_ = true;
                }
            });
        }
        const model::Repo &repo = RepoOf(w.id);
        // The sidebar's branches come from history, which not every tab asks for.
        if (test_sync_done_ && w.state != "syncing" && repo.history == model::Load::None)
            LoadHistory();
        ready = test_sync_done_ && w.state != "syncing" && repo.history == model::Load::Ready;
        if (test_tab_ == "files" || test_tab_.empty()) {
            auto root = repo.dir_state.find("");
            ready = ready && root != repo.dir_state.end() && root->second == model::Load::Ready;
        } else if (test_tab_ == "changes") {
            ready = ready && repo.changes_state == model::Load::Ready;
        } else if (test_tab_ == "graph" || test_tab_ == "tree") {
            ready = ready && repo.revisions_loading.empty();
        } else if (test_tab_ == "locks") {
            ready = ready && repo.locks_state == model::Load::Ready;
        }
    }
    if (!ready) {
        test_settled_frames_ = 0;
        return;
    }
    // A few frames for answers asked for while drawing to land and be drawn.
    if (++test_settled_frames_ < 3)
        return;
    test_drawn_ = true;
}

void App::Screenshot(const uhdk_window_metrics &metrics) {
    uint32_t w = metrics.framebuffer_width, h = metrics.framebuffer_height;
    std::vector<uint8_t> pixels(size_t(w) * h * 4), flipped(pixels.size());
    gl_.PixelStorei(GL_PACK_ALIGNMENT, 1);
    gl_.ReadPixels(0, 0, GLsizei(w), GLsizei(h), GL_RGBA, GL_UNSIGNED_BYTE, pixels.data());
    for (uint32_t y = 0; y < h; ++y)
        std::memcpy(&flipped[size_t(y) * w * 4], &pixels[size_t(h - 1 - y) * w * 4], size_t(w) * 4);
    for (size_t i = 3; i < flipped.size(); i += 4)
        flipped[i] = 255;
    if (png::WriteRgba(screenshot_, flipped.data(), w, h))
        std::printf("forge-desktop: --test: wrote %s (%ux%u)\n", screenshot_.c_str(), w, h);
    else
        std::fprintf(stderr, "forge-desktop: --test: cannot write %s\n", screenshot_.c_str());
}

bool App::Run(bool start_hidden) {
    uhdk_options options = {};
    options.struct_size = sizeof options;
    options.render_mode = UHDK_RENDER_ON_DEMAND;
    options.application_id = {"org.loreforge.Desktop", 21};
    options.title = {"lore-forge", 10};
    options.content_size = {1100, 720};
    options.min_size = {800, 500};
    options.request_focus = !start_hidden && !test_;
    if (!Check(uhdk_open(&options, &session_), "open session"))
        return false;

    bool ok = Initialize();
    if (ok)
        CreateTray();
    hide_when_tray_ready_ = start_hidden;

    const uint64_t deadline = uhdk_get_time_ns(session_) + 60'000'000'000ull;
    if (test_)
        Check(uhdk_set_wake_deadline(session_, deadline), "set test deadline");

    uhdk_frame frame = {};
    while (ok && uhdk_next_frame(session_, &frame)) {
        for (uint64_t i = 0; i < frame.events.len; ++i)
            HandleEvent(frame.events.ptr[i]);
        HandleIncoming();
        if (test_ && !quitting_ && (test_failed_ || uhdk_get_time_ns(session_) >= deadline)) {
            if (!test_failed_)
                std::fprintf(stderr, "forge-desktop: --test: not done in time (%s)\n",
                             client_ ? client_->Detail().c_str() : error_.c_str());
            ok = false;
            uhdk_quit(session_);
        }
        if (!quitting_ && frame.drawable) {
            Draw(frame.metrics);
            if (test_) {
                bool was_drawn = test_drawn_;
                TestStep();
                if (was_drawn) {
                    if (!screenshot_.empty())
                        Screenshot(frame.metrics);
                    std::printf("forge-desktop: --test: PASS (%s, %zu workspaces)\n", service_name_.c_str(),
                                workspaces_.size());
                    client_->SetAutoStart(false);
                    client_->Call("shutdown");
                    quitting_ = true;
                    uhdk_quit(session_);
                }
            }
        }
        if (!Check(uhdk_end_frame(session_), "end frame")) {
            ok = false;
            break;
        }
        // Native changes belong between frames.
        UpdateTray();
        if (hide_when_tray_ready_ && tray_available_) {
            hide_when_tray_ready_ = false;
            Check(uhdk_window_set_visible(window_, UHDK_FALSE), "hide window");
        }
        if (redraw_frames_ > 0) {
            --redraw_frames_;
            Check(uhdk_set_wake_deadline(session_, uhdk_get_time_ns(session_) + 16'000'000ull), "schedule redraw");
        } else if (test_) {
            Check(uhdk_set_wake_deadline(session_, uhdk_get_time_ns(session_) + 100'000'000ull), "schedule test wake");
        }
    }
    if (ok && !Check(uhdk_get_status(session_), "frame loop"))
        ok = false;
    Shutdown();
    uhdk_close(session_);
    return ok && !test_failed_;
}

} // namespace

int main(int argc, char **argv) {
    bool hidden = false, test = false;
    std::string config_from, screenshot, tab = "files";
    for (int i = 1; i < argc; ++i) {
        if (!std::strcmp(argv[i], "--licenses")) {
            std::printf("forge-desktop includes the following.\n\n"
                        "== IBM VGA 8x16 font ==\n%s\n"
                        "== Dear ImGui ==\n%s\n"
                        "== UHDK ==\n%s\n"
                        "== glad (in UHDK) ==\n%s",
                        kFontLicense, kImguiLicense, kUhdkLicense, kGladLicense);
            return 0;
        } else if (!std::strcmp(argv[i], "--hidden")) {
            hidden = true;
        } else if (!std::strcmp(argv[i], "--test")) {
            test = true;
        } else if (!std::strcmp(argv[i], "--service") && i + 1 < argc) {
            platform::SetServiceExecutable(argv[++i]);
        } else if (!std::strncmp(argv[i], "--liblore=", 10)) {
            // Read by the service this GUI starts.
            platform::SetEnv("LORE_FORGE_LIBLORE", argv[i] + 10);
        } else if (!std::strcmp(argv[i], "--config-from") && i + 1 < argc) {
            config_from = argv[++i];
        } else if (!std::strcmp(argv[i], "--tab") && i + 1 < argc) {
            tab = argv[++i];
        } else if (!std::strcmp(argv[i], "--screenshot") && i + 1 < argc) {
            screenshot = argv[++i];
        } else {
            std::fprintf(stderr, "Usage: forge-desktop [--hidden] [--service PATH] [--liblore=PATH]\n"
                                 "       forge-desktop --licenses\n"
                                 "       forge-desktop --test [--service PATH] [--liblore=PATH] [--config-from FILE]\n"
                                 "                         [--screenshot FILE] [--tab files|graph|tree|changes|locks]\n");
            return 2;
        }
    }
    if (test) {
        if (!NormalizeServerWorks() || !TransferTextWorks())
            return 1;
        // Never touch the user's own service: the spawned one inherits this directory.
        std::string dir, error;
        if (!platform::MakeTempDir(dir, error)) {
            std::fprintf(stderr, "forge-desktop: --test: %s\n", error.c_str());
            return 1;
        }
        platform::SetEnv("LORE_FORGE_DESKTOP_DIR", dir);
        std::printf("forge-desktop: --test: private service directory %s\n", dir.c_str());
        if (!config_from.empty()) {
            std::ifstream in(config_from, std::ios::binary);
            std::ofstream out(dir + "/desktop.toml", std::ios::binary);
            if (!in || !(out << in.rdbuf())) {
                std::fprintf(stderr, "forge-desktop: --test: cannot copy %s\n", config_from.c_str());
                return 1;
            }
        }
    } else if (!config_from.empty() || !screenshot.empty()) {
        std::fprintf(stderr, "forge-desktop: --config-from and --screenshot need --test\n");
        return 2;
    }
    App app(test, screenshot, tab);
    return app.Run(hidden) ? 0 : 1;
}
