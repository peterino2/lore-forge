// forge-desktop: lore-forge's tray application.
//
// A UHDK window drawn with Dear ImGui, a tray icon, and a connection to forge-service, which
// does the actual work. Closing the window hides it to the tray when there is one; the tray's
// Quit ends the GUI, and the service keeps running.
//
//   forge-desktop            open the window
//   forge-desktop --hidden   start in the tray
//   forge-desktop --test     against a private service in a temporary directory: connect,
//                            draw, stop that service, and exit 0 once it has answered
//   --service PATH           the forge-service to start (default: the one beside this program)
//   --config-from FILE       with --test: the private service's desktop.toml; the test then
//                            syncs the first workspace and waits for its progress
//   --screenshot FILE        with --test: write the final frame as a PNG
//   --tab files|graph|tree   the explorer tab to open on
//   forge-desktop --licenses print the licences of what is compiled in
#define UHDK_ENABLE_OPENGL
#include "uhdk.h"

#include "backends/imgui_impl_opengl3.h"
#include "imgui.h"
#include "imgui_impl_uhdk.h"
#include "json.hpp"
#include "png.hpp"
#include "platform.hpp"
#include "service_client.hpp"
#include "explorer.hpp"
#include "theme.hpp"

#include <cmath>
#include <cstdio>
#include <cstring>
#include <fstream>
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

enum : uhdk_request_tag { kClipboardTag = 1, kOpenUrlTag = 2 };
enum : uint64_t { kMenuOpen = 1, kMenuSyncAll = 2 };

struct Activity {
    std::string phase; // started, running, finished, failed; empty when none
    std::string message;
    float progress = -1;
};

struct Workspace {
    std::string id, name, path, remote, state, autosync;
    Activity activity;
};

std::vector<Workspace> ParseWorkspaces(const json::Value &list, const std::vector<Workspace> &previous) {
    std::vector<Workspace> out;
    for (const auto &item : list.items()) {
        Workspace w;
        w.id = item["id"].str();
        w.name = item["name"].str();
        w.path = item["path"].str();
        w.remote = item["remote"].str();
        w.state = item["state"].str();
        w.autosync = item["autosync"].str();
        for (const auto &old : previous)
            if (old.id == w.id)
                w.activity = old.activity;
        out.push_back(std::move(w));
    }
    return out;
}

class App {
  public:
    App(bool test, std::string screenshot, const std::string &tab) : test_(test), screenshot_(std::move(screenshot)) {
        explorer_.SetTab(tab);
    }

    bool Run(bool start_hidden);

  private:
    bool Initialize();
    void Shutdown();
    void CreateTray();
    void UpdateTray();
    void HandleEvent(const uhdk_event &event);
    void HandleIncoming();
    void HandleMessage(const json::Value &message);
    void Draw(const uhdk_window_metrics &metrics);
    void DrawHeader();
    void DrawSidebar();
    void DrawFooter();
    const Workspace *SelectedWorkspace() const;
    void SyncAll();
    void Show();
    bool Connected() const { return client_ && client_->GetState() == ServiceClient::State::Connected && greeted_; }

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
    std::string error_;
    std::vector<Workspace> workspaces_;
    bool have_status_ = false;
    std::string selected_workspace_;
    Explorer explorer_;

    std::string tray_tooltip_;
    bool tray_sync_enabled_ = false;
    bool test_drawn_ = false;
    bool test_sync_sent_ = false;
    bool test_saw_progress_ = false;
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

void App::SyncAll() {
    if (!Connected())
        return;
    for (const auto &w : workspaces_)
        if (w.state != "syncing")
            client_->Call("sync_now", "{\"workspace\":" + json::Quote(w.id) + "}");
}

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
    case UHDK_EVENT_WAKE:
        break;
    default:
        redraw_frames_ = 2;
        break;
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
            greeted_ = false;
            have_status_ = false;
            for (auto &w : workspaces_)
                w.state = "unknown";
            break;
        case ServiceClient::Incoming::Kind::Message:
            HandleMessage(incoming.message);
            break;
        }
    }
}

void App::HandleMessage(const json::Value &message) {
    const std::string &method = message["method"].str();
    if (!method.empty()) {
        const json::Value &params = message["params"];
        if (method == "workspaces") {
            workspaces_ = ParseWorkspaces(params, workspaces_);
        } else if (method == "activity") {
            for (auto &w : workspaces_)
                if (w.id == params["workspace"].str()) {
                    w.activity.phase = params["phase"].str();
                    w.activity.message = params["message"].str();
                    w.activity.progress = float(params["progress"].num(-1));
                    if (test_ && w.activity.phase == "running" && w.activity.progress >= 0.5f)
                        test_saw_progress_ = true;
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
    if (error.is_object()) {
        error_ = error["message"].str();
        return;
    }
    const json::Value &result = message["result"];
    if (result.has("workspaces")) {
        workspaces_ = ParseWorkspaces(result["workspaces"], workspaces_);
        have_status_ = true;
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

const Workspace *App::SelectedWorkspace() const {
    for (const auto &w : workspaces_)
        if (w.id == selected_workspace_)
            return &w;
    return workspaces_.empty() ? nullptr : &workspaces_.front();
}

void App::DrawSidebar() {
    theme::TextColoured(theme::kMuted, "WORKSPACES");
    const Workspace *selected = SelectedWorkspace();
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, {0, 0});
    for (const auto &w : workspaces_) {
        ImGui::PushID(w.id.c_str());
        if (theme::Row("ws", selected == &w, 38))
            selected_workspace_ = w.id;
        ImVec2 p = ImGui::GetItemRectMin(), q = ImGui::GetItemRectMax();
        ImGui::GetWindowDrawList()->AddRectFilled({p.x + 8, p.y + 6}, {p.x + 16, p.y + 14}, StateColour(w.state));
        float right = q.x - 6;
        if (w.state == "syncing" && w.activity.progress >= 0) {
            char percent[8];
            std::snprintf(percent, sizeof percent, "%d%%", int(w.activity.progress * 100 + 0.5f));
            right -= ImGui::CalcTextSize(percent).x;
            theme::TextAt({right, p.y + 2}, theme::kSpark, percent);
            right -= 8;
        }
        theme::TextAt({p.x + 24, p.y + 2}, theme::kPaper, w.name.c_str(), right);
        theme::TextAt({p.x + 24, p.y + 19}, theme::kMuted, w.path.c_str(), q.x - 6);
        ImGui::PopID();
    }
    ImGui::PopStyleVar();
    if (Connected() && have_status_ && workspaces_.empty()) {
        theme::TextColoured(theme::kPaper, "no workspaces");
        ImGui::PushStyleColor(ImGuiCol_Text, theme::kMuted);
        ImGui::TextWrapped("add [[workspace]] to %s", paths_.config_file.c_str());
        ImGui::PopStyleColor();
    }
    ImGui::Dummy({0, 8});
    explorer_.DrawBranches();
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
    std::string status = Connected() ? service_name_
                         : client_   ? (client_->Detail().empty() ? "looking for service" : client_->Detail())
                                     : error_;
    theme::TextAt({p.x, p.y + 4}, theme::kMuted, status.c_str(), right - buttons_w - 12);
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

    if (!error_.empty()) {
        if (theme::Button("X"))
            error_.clear();
        ImGui::SameLine(0, 12);
        ImGui::AlignTextToFramePadding();
        ImGui::PushStyleColor(ImGuiCol_Text, theme::kRed);
        ImGui::TextWrapped("%s", error_.c_str());
        ImGui::PopStyleColor();
    }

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
    WorkspaceView view;
    const Workspace *w = SelectedWorkspace();
    view.name = w ? w->name : "sample";
    view.syncing = w && w->state == "syncing";
    view.progress = w ? w->activity.progress : -1;
    view.message = w ? w->activity.message : "";
    view.can_sync = w && Connected();
    if (explorer_.Draw(view) && w)
        client_->Call("sync_now", "{\"workspace\":" + json::Quote(w->id) + "}");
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

    const uint64_t deadline = uhdk_get_time_ns(session_) + 20'000'000'000ull;
    if (test_)
        Check(uhdk_set_wake_deadline(session_, deadline), "set test deadline");

    uhdk_frame frame = {};
    while (ok && uhdk_next_frame(session_, &frame)) {
        for (uint64_t i = 0; i < frame.events.len; ++i)
            HandleEvent(frame.events.ptr[i]);
        HandleIncoming();
        if (test_ && !quitting_ && uhdk_get_time_ns(session_) >= deadline) {
            std::fprintf(stderr, "forge-desktop: --test: the service did not answer in time (%s)\n",
                         client_ ? client_->Detail().c_str() : error_.c_str());
            ok = false;
            uhdk_quit(session_);
        }
        if (!quitting_ && frame.drawable) {
            Draw(frame.metrics);
            if (test_ && Connected() && have_status_ && !test_sync_sent_ && !workspaces_.empty()) {
                test_sync_sent_ = true;
                client_->Call("sync_now", "{\"workspace\":" + json::Quote(workspaces_[0].id) + "}");
            }
            if (test_ && Connected() && have_status_ && (workspaces_.empty() || test_saw_progress_)) {
                if (test_drawn_) {
                    if (!screenshot_.empty())
                        Screenshot(frame.metrics);
                    std::printf("forge-desktop: --test: PASS (%s, %zu workspaces)\n", service_name_.c_str(),
                                workspaces_.size());
                    client_->SetAutoStart(false);
                    client_->Call("shutdown");
                    quitting_ = true;
                    uhdk_quit(session_);
                }
                test_drawn_ = true;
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
    return ok;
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
        } else if (!std::strcmp(argv[i], "--config-from") && i + 1 < argc) {
            config_from = argv[++i];
        } else if (!std::strcmp(argv[i], "--tab") && i + 1 < argc) {
            tab = argv[++i];
        } else if (!std::strcmp(argv[i], "--screenshot") && i + 1 < argc) {
            screenshot = argv[++i];
        } else {
            std::fprintf(stderr, "Usage: forge-desktop [--hidden] [--service PATH]\n"
                                 "       forge-desktop --licenses\n"
                                 "       forge-desktop --test [--service PATH] [--config-from FILE] [--screenshot FILE]\n"
                                 "                         [--tab files|graph|tree]\n");
            return 2;
        }
    }
    if (test) {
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
