#include "explorer.hpp"

#include "theme.hpp"

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <functional>

namespace {

constexpr float kRowH = 20;  // list rows: one text line and 2 px above and below
constexpr float kLaneW = 14; // graph lane spacing
constexpr float kRevW = 72;  // the revision id column

void Box(ImVec2 a, ImVec2 b, ImU32 colour) {
    ImGui::GetWindowDrawList()->AddRectFilled({std::floor(a.x), std::floor(a.y)}, {std::floor(b.x), std::floor(b.y)},
                                              colour);
}

// An inset list: ink background, no padding, rows touching.
void BeginList(const char *id, ImVec2 size, ImVec2 padding = {1, 1}) {
    ImGui::PushStyleColor(ImGuiCol_ChildBg, theme::kInk);
    ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, padding);
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, {0, 0});
    ImGui::BeginChild(id, size, ImGuiChildFlags_Borders);
}

void EndList() {
    ImGui::EndChild();
    ImGui::PopStyleVar(2);
    ImGui::PopStyleColor();
}

void Gap(float height) {
    ImGui::SetCursorPosY(ImGui::GetCursorPosY() + height);
}

// A non-interactive header row of column labels.
void HeaderRow(std::initializer_list<std::pair<float, const char *>> columns) {
    ImVec2 p = ImGui::GetCursorScreenPos();
    float width = ImGui::GetContentRegionAvail().x;
    ImGui::Dummy({width, kRowH});
    Box(p, {p.x + width, p.y + kRowH}, theme::kPanel);
    for (const auto &[x, label] : columns)
        theme::TextAt({p.x + x, p.y + 2}, theme::kMuted, label);
}

// A muted line inside a list, for loading and empty states.
void Note(const char *text, ImU32 colour = theme::kMuted) {
    ImVec2 p = ImGui::GetCursorScreenPos();
    ImGui::Dummy({ImGui::GetContentRegionAvail().x, kRowH});
    theme::TextAt({p.x + 8, p.y + 2}, colour, text, p.x + ImGui::GetItemRectSize().x);
}

ImU32 FileTint(const std::string &name) {
    auto ends = [&name](const char *suffix) {
        size_t n = std::char_traits<char>::length(suffix);
        return name.size() >= n && name.compare(name.size() - n, n, suffix) == 0;
    };
    if (ends(".cpp") || ends(".h") || ends(".hpp") || ends(".rs") || ends(".cs"))
        return theme::kGreen;
    if (ends(".png") || ends(".fbx") || ends(".psd") || ends(".jpg"))
        return theme::kBlue;
    if (ends(".umap") || ends(".uasset"))
        return theme::kForge;
    if (ends(".ogg") || ends(".wav"))
        return theme::kSpark;
    return theme::kMuted;
}

std::string Parent(const std::string &path) {
    size_t slash = path.rfind('/');
    return slash == std::string::npos ? std::string() : path.substr(0, slash);
}

std::string BaseName(const std::string &path) {
    size_t slash = path.rfind('/');
    return slash == std::string::npos ? path : path.substr(slash + 1);
}

const char *ChangeLabel(model::Action action, ImU32 &colour) {
    switch (action) {
    case model::Action::Add: colour = theme::kGreen; return "A";
    case model::Action::Delete: colour = theme::kRed; return "D";
    case model::Action::Move: colour = theme::kBlue; return "R";
    case model::Action::Copy: colour = theme::kBlue; return "C";
    default: colour = theme::kSpark; return "M";
    }
}

// The working-copy state tag for a file list row.
const char *StateLabel(model::Action action, ImU32 &colour) {
    switch (action) {
    case model::Action::Add: colour = theme::kGreen; return "NEW";
    case model::Action::Delete: colour = theme::kRed; return "DEL";
    case model::Action::Move:
    case model::Action::Copy: colour = theme::kBlue; return "MOVE";
    case model::Action::Modify: colour = theme::kSpark; return "MOD";
    default: return nullptr;
    }
}

// The pixel checkbox: an inset square, filled when on.
void PixelCheck(ImVec2 p, bool on, bool enabled = true) {
    Box(p, {p.x + 12, p.y + 12}, enabled ? theme::kMuted : theme::kRaised);
    Box({p.x + 1, p.y + 1}, {p.x + 11, p.y + 11}, theme::kInk);
    if (on)
        Box({p.x + 3, p.y + 3}, {p.x + 9, p.y + 9}, enabled ? theme::kForge : theme::kRaised);
}

// A checkbox with a label after it, as tall as a button. True when clicked.
bool CheckBox(const char *label, bool &value, bool enabled = true) {
    ImVec2 p = ImGui::GetCursorScreenPos();
    float h = ImGui::GetFrameHeight();
    ImGui::BeginDisabled(!enabled);
    bool clicked = ImGui::InvisibleButton(label, {20 + ImGui::CalcTextSize(label).x, h});
    ImGui::EndDisabled();
    if (clicked)
        value = !value;
    PixelCheck({p.x, std::floor(p.y + (h - 12) / 2)}, value, enabled);
    ImU32 colour = !enabled ? theme::kMuted : ImGui::IsItemHovered() ? theme::kSpark : theme::kPaper;
    theme::TextAt({p.x + 20, std::floor(p.y + (h - ImGui::GetTextLineHeight()) / 2)}, colour, label);
    return clicked;
}

float CheckBoxWidth(const char *label) {
    return 20 + ImGui::CalcTextSize(label).x;
}

// Whether a click adds to a selection instead of replacing it.
bool Adding() {
    const ImGuiIO &io = ImGui::GetIO();
    return io.KeyCtrl || io.KeySuper || io.KeyShift;
}

// A click on a row of a list with several rows chosen at once.
void Choose(std::set<std::string> &chosen, const std::string &key) {
    if (!Adding()) {
        chosen = {key};
    } else if (!chosen.erase(key)) {
        chosen.insert(key);
    }
}

const char *AutosyncLabel(const std::string &autosync) {
    if (autosync == "interval")
        return "INTERVAL";
    if (autosync == "on_change")
        return "ON CHANGE";
    return "OFF";
}

} // namespace

void Explorer::SetTab(const std::string &name) {
    if (name == "graph")
        tab_ = Tab::Graph;
    else if (name == "tree")
        tab_ = Tab::Tree;
    else if (name == "changes")
        tab_ = Tab::Changes;
    else if (name == "locks")
        tab_ = Tab::Locks;
    else
        tab_ = Tab::Files;
}

ImU32 Explorer::BranchColour(const model::Repo &repo, const std::string &branch_id) const {
    const model::Branch *b = repo.FindBranch(branch_id);
    return b ? b->colour : theme::kMuted;
}

void Explorer::GoToFile(const std::string &path) {
    dir_ = Parent(path);
    for (std::string d = dir_; !d.empty(); d = Parent(d))
        open_dirs_.insert(d);
    selected_path_ = path;
    tab_ = Tab::Files;
}

void Explorer::SelectRevision(const std::string &signature) {
    selected_rev_ = signature;
    scroll_to_rev_ = true;
}

// Lane layout, newest first: each lane holds the revision it is waiting to reach. The web
// GRAPH uses the same rules (crates/forge-web/src/pages/graph.rs).
void Explorer::Layout(const model::Repo &repo) {
    size_t key = repo.revisions.size() * 31 + (repo.revisions.empty() ? 0 : std::hash<std::string>()(repo.revisions[0].signature));
    if (key == graph_key_ && graph_.size() == repo.revisions.size())
        return;
    graph_key_ = key;
    graph_.clear();
    lanes_ = 1;
    std::vector<std::string> lanes;
    auto free_lane = [&lanes] {
        for (size_t i = 0; i < lanes.size(); ++i)
            if (lanes[i].empty())
                return int(i);
        lanes.emplace_back();
        return int(lanes.size() - 1);
    };
    for (const auto &rev : repo.revisions) {
        GraphRow row;
        row.before = lanes;
        row.node = -1;
        for (size_t i = 0; i < lanes.size(); ++i)
            if (lanes[i] == rev.signature) {
                row.incoming.push_back(int(i));
                if (row.node < 0)
                    row.node = int(i);
            }
        if (row.node < 0)
            row.node = free_lane(); // a branch head: nothing above leads here
        for (int i : row.incoming)
            lanes[i].clear();
        for (size_t k = 0; k < rev.parents.size(); ++k) {
            const std::string &parent = rev.parents[k];
            int lane = -1;
            for (size_t i = 0; i < lanes.size() && lane < 0; ++i)
                if (lanes[i] == parent)
                    lane = int(i); // another child already leads there: join it
            if (lane < 0) {
                lane = k == 0 && lanes[row.node].empty() ? row.node : free_lane();
                lanes[lane] = parent;
            }
            row.parents.push_back({lane, k == 0});
        }
        while (!lanes.empty() && lanes.back().empty())
            lanes.pop_back();
        row.after = lanes;
        lanes_ = std::max({lanes_, int(row.before.size()), int(row.after.size()), row.node + 1});
        graph_.push_back(std::move(row));
    }
}

void Explorer::DrawBranches(const model::Repo &repo) {
    theme::TextColoured(theme::kMuted, "BRANCHES");
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, {0, 0});
    for (const auto &b : repo.branches) {
        ImGui::PushID(b.id.c_str());
        if (theme::Row("branch", tab_ != Tab::Files && tab_ != Tab::Changes && selected_rev_ == b.head, kRowH)) {
            SelectRevision(b.head);
            open_branches_.insert(b.id);
            if (tab_ == Tab::Files || tab_ == Tab::Changes)
                tab_ = Tab::Graph;
        }
        ImVec2 p = ImGui::GetItemRectMin();
        Box({p.x + 8, p.y + 6}, {p.x + 16, p.y + 14}, b.colour);
        theme::TextAt({p.x + 24, p.y + 2}, b.remote_only ? theme::kMuted : theme::kPaper, b.name.c_str(),
                      ImGui::GetItemRectMax().x - 20);
        if (b.current)
            theme::TextAt({ImGui::GetItemRectMax().x - 16, p.y + 2}, theme::kForge, "*");
        ImGui::PopID();
    }
    ImGui::PopStyleVar();
    if (repo.history == model::Load::Loading && repo.branches.empty())
        theme::TextColoured(theme::kMuted, "reading");
}

void Explorer::DrawBar(const model::Workspace &ws, const model::Repo &repo, ExplorerHost &host, bool connected) {
    // Name, branch, revision and flags on the left; sign-in, progress and SYNC on the right.
    ImVec2 p = ImGui::GetCursorScreenPos();
    float right = p.x + ImGui::GetContentRegionAvail().x;
    float x = p.x, y = p.y + 4;
    theme::TextAt({x, y}, theme::kPaper, ws.name.c_str());
    x += ImGui::CalcTextSize(ws.name.c_str()).x + 12;
    if (!ws.branch.empty()) {
        const model::Branch *current = repo.CurrentBranch();
        ImU32 colour = current && current->name == ws.branch ? current->colour : theme::kForge;
        theme::TagAt({x, y}, ws.branch.c_str(), colour);
        x += theme::TagWidth(ws.branch.c_str()) + 8;
    }
    if (ws.revision) {
        std::string rev = "r" + std::to_string(ws.revision) + " " + model::Short(ws.signature);
        theme::TextAt({x, y}, theme::kMuted, rev.c_str());
        x += ImGui::CalcTextSize(rev.c_str()).x + 12;
    }
    auto flag = [&](const char *label, ImU32 colour) {
        theme::TagAt({x, y}, label, colour);
        x += theme::TagWidth(label) + 6;
    };
    if (ws.ahead)
        flag("AHEAD", theme::kBlue);
    if (ws.behind)
        flag("BEHIND", theme::kSpark);
    if (ws.state != "unknown" && !ws.online)
        flag("OFFLINE", theme::kRed);

    if (ws.lock_on_edit)
        flag("LOCK ON EDIT", theme::kBlue);

    bool busy = ws.state == "syncing";
    std::string autosync = "AUTO ";
    if (ws.autosync == "interval")
        autosync += ws.interval_s % 60 ? std::to_string(ws.interval_s) + "S" : std::to_string(ws.interval_s / 60) + "M";
    else
        autosync += AutosyncLabel(ws.autosync);
    float autosync_w = theme::ButtonWidth(autosync.c_str());
    float button_x = std::floor(right - theme::ButtonWidth("SYNC") - autosync_w - 12);
    bool sign_in = ws.state != "unknown" && ws.online && !ws.signed_in;
    if (sign_in)
        button_x -= theme::ButtonWidth("SIGN IN") + 12;
    if (busy) {
        const float bar = 160;
        ImGui::SetCursorScreenPos({button_x - 12 - bar, p.y + 5});
        theme::Progress(ws.activity.progress < 0 ? 0 : ws.activity.progress, bar);
        float mw = ImGui::CalcTextSize(ws.activity.message.c_str()).x;
        theme::TextAt({std::max(x, button_x - 24 - bar - mw), y}, theme::kMuted, ws.activity.message.c_str(), button_x - 24 - bar);
    } else if (ws.activity.last.Any()) {
        // The last transfer, until the next starts.
        std::string last = model::DescribeFinished(ws.activity.last);
        float lw = ImGui::CalcTextSize(last.c_str()).x;
        theme::TextAt({std::max(x, button_x - 12 - lw), y}, theme::kMuted, last.c_str(), button_x - 12);
    }
    ImGui::SetCursorScreenPos({button_x, p.y});
    if (sign_in) {
        if (theme::Button("SIGN IN", connected, true))
            host.SignIn();
        ImGui::SameLine(0, 12);
    }
    if (theme::Button(autosync.c_str(), connected)) {
        interval_min_ = int(std::max<uint64_t>(1, ws.interval_s / 60));
        ImGui::OpenPopup("autosync");
    }
    if (ImGui::IsItemHovered() && !ImGui::IsPopupOpen("autosync"))
        ImGui::SetTooltip("autosync pulls others' revisions; it never pushes");
    DrawAutosync(ws, host, connected);
    ImGui::SameLine(0, 12);
    if (theme::Button("SYNC", connected && !busy && ws.signed_in, !sign_in))
        host.Sync();
    ImGui::SetCursorScreenPos({p.x, p.y + ImGui::GetFrameHeight() + 2 + 6});
    if (busy && ws.activity.transfer.Any())
        theme::TextColoured(theme::kSpark, model::DescribeRunning(ws.activity.transfer).c_str());
    if (!ws.error.empty()) {
        ImGui::PushStyleColor(ImGuiCol_Text, theme::kRed);
        ImGui::TextWrapped("%s", ws.error.c_str());
        ImGui::PopStyleColor();
    }
    if (!ws.warning.empty()) {
        ImGui::PushStyleColor(ImGuiCol_Text, theme::kSpark);
        ImGui::TextWrapped("%s", ws.warning.c_str());
        ImGui::PopStyleColor();
    }
    Gap(4);
}

// The AUTO button's popup: when to pull, and locking binary files on their first edit.
void Explorer::DrawAutosync(const model::Workspace &ws, ExplorerHost &host, bool connected) {
    ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, {12, 10});
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, {8, 8});
    if (!ImGui::BeginPopup("autosync")) {
        ImGui::PopStyleVar(2);
        return;
    }
    theme::TextColoured(theme::kMuted, "AUTOSYNC");
    const char *modes[] = {"off", "interval", "on_change"};
    for (size_t i = 0; i < 3; ++i) {
        if (i)
            ImGui::SameLine(0, 8);
        if (theme::Button(AutosyncLabel(modes[i]), connected, ws.autosync == modes[i]) && ws.autosync != modes[i])
            host.SetAutosync(modes[i], uint64_t(interval_min_) * 60);
    }
    ImGui::AlignTextToFramePadding();
    theme::TextColoured(ws.autosync == "off" ? theme::kRaised : theme::kMuted, "EVERY");
    ImGui::SameLine(0, 8);
    ImGui::PushStyleColor(ImGuiCol_FrameBg, theme::kInk);
    ImGui::SetNextItemWidth(110);
    ImGui::InputInt("##minutes", &interval_min_, 1, 5);
    ImGui::PopStyleColor();
    interval_min_ = std::clamp(interval_min_, 1, 24 * 60);
    if (ImGui::IsItemDeactivatedAfterEdit() || (ImGui::IsItemEdited() && !ImGui::IsItemActive()))
        host.SetAutosync(ws.autosync, uint64_t(interval_min_) * 60);
    ImGui::SameLine(0, 8);
    theme::TextColoured(ws.autosync == "off" ? theme::kRaised : theme::kMuted, "MIN");
    theme::TextColoured(theme::kMuted, ws.autosync == "on_change" ? "pulls when someone pushes; checks every interval too"
                                       : ws.autosync == "interval" ? "pulls every interval"
                                                                   : "pulls only on SYNC");
    theme::TextColoured(theme::kMuted, "held back while your edits overlap theirs");
    theme::Rule();
    bool lock_on_edit = ws.lock_on_edit;
    if (CheckBox("LOCK BINARY FILES ON FIRST EDIT", lock_on_edit, connected))
        host.SetLockOnEdit(lock_on_edit);
    ImGui::EndPopup();
    ImGui::PopStyleVar(2);
}

void Explorer::Draw(const model::Workspace &ws, model::Repo &repo, ExplorerHost &host, bool connected) {
    if (workspace_ != ws.id) {
        workspace_ = ws.id;
        dir_.clear();
        selected_path_.clear();
        selected_rev_.clear();
        open_dirs_.clear();
        open_branches_.clear();
        open_revisions_.clear();
        marked_.clear();
        lock_marked_.clear();
        keep_locks_ = false;
        graph_key_ = 0;
        graph_.clear();
    }
    if (connected && repo.history == model::Load::None)
        host.LoadHistory();
    Layout(repo);
    if (selected_rev_.empty() || (!repo.revisions.empty() && !repo.FindRevision(selected_rev_)))
        selected_rev_ = !ws.signature.empty() ? ws.signature : repo.revisions.empty() ? "" : repo.revisions[0].signature;
    if (const model::Branch *current = repo.CurrentBranch(); current && open_branches_.empty())
        open_branches_.insert(current->id);

    DrawBar(ws, repo, host, connected);

    // Tabs, touching the panel below.
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, {4, 0});
    if (theme::Tab("FILES", tab_ == Tab::Files))
        tab_ = Tab::Files;
    ImGui::SameLine();
    if (theme::Tab("GRAPH", tab_ == Tab::Graph))
        tab_ = Tab::Graph;
    ImGui::SameLine();
    if (theme::Tab("TREE", tab_ == Tab::Tree))
        tab_ = Tab::Tree;
    ImGui::SameLine();
    std::string changes = ws.changes ? "CHANGES " + std::to_string(ws.changes) : "CHANGES";
    if (theme::Tab(changes.c_str(), tab_ == Tab::Changes))
        tab_ = Tab::Changes;
    ImGui::SameLine();
    if (connected && repo.locks_state == model::Load::None)
        host.LoadLocks();
    std::string locks = repo.locks.empty() ? "LOCKS" : "LOCKS " + std::to_string(repo.locks.size());
    if (theme::Tab(locks.c_str(), tab_ == Tab::Locks))
        tab_ = Tab::Locks;
    ImGui::PopStyleVar();

    ImGui::PushStyleColor(ImGuiCol_ChildBg, theme::kPanel);
    ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, {8, 8});
    ImGui::BeginChild("panel", {0, 0}, ImGuiChildFlags_Borders);
    if (!connected) {
        theme::TextColoured(theme::kMuted, "no service");
    } else {
        switch (tab_) {
        case Tab::Files: DrawFiles(ws, repo, host); break;
        case Tab::Graph: DrawGraph(repo, host); break;
        case Tab::Tree: DrawTree(repo, host); break;
        case Tab::Changes: DrawChanges(ws, repo, host, connected); break;
        case Tab::Locks: DrawLocks(ws, repo, host, connected); break;
        }
        if (tab_ == Tab::Files)
            DrawFileDetails(ws, repo, host);
    }
    ImGui::EndChild();
    ImGui::PopStyleVar();
    ImGui::PopStyleColor();
}

// ---- Files

void Explorer::DrawFiles(const model::Workspace &ws, model::Repo &repo, ExplorerHost &host) {
    if (repo.dir_state[dir_] == model::Load::None)
        host.LoadDir(dir_);
    const ImVec2 row = ImGui::GetCursorScreenPos();
    const float row_right = row.x + ImGui::GetContentRegionAvail().x;
    if (theme::Button("UP", !dir_.empty()))
        dir_ = Parent(dir_);
    ImGui::SameLine(0, 12);
    if (theme::Button("REFRESH"))
        host.Refresh();
    float y = ImGui::GetItemRectMin().y + 4;

    // LOCK and UNLOCK act on the chosen files, right-aligned on this row.
    std::vector<std::string> to_lock, to_unlock;
    for (const auto &path : marked_) {
        const model::FileEntry *e = repo.FindEntry(path);
        if (!e || e->change == model::Action::Delete)
            continue;
        if (e->lock.empty())
            to_lock.push_back(path);
        else if (e->lock_mine)
            to_unlock.push_back(path);
    }
    bool can = ws.signed_in && ws.state != "syncing";
    float buttons_x = std::floor(row_right - theme::ButtonWidth("LOCK") - theme::ButtonWidth("UNLOCK") - 12);
    float crumbs_right = buttons_x - 16;
    ImGui::PushClipRect({row.x, row.y}, {crumbs_right, row.y + ImGui::GetFrameHeight() + 2}, true);
    std::vector<std::pair<std::string, std::string>> crumbs = {{"/", ""}};
    for (std::string d = dir_; !d.empty(); d = Parent(d))
        crumbs.insert(crumbs.begin() + 1, {BaseName(d), d});
    for (size_t i = 0; i < crumbs.size(); ++i) {
        ImGui::SameLine(0, i ? 6 : 14);
        ImGui::SetCursorScreenPos({ImGui::GetCursorScreenPos().x, y});
        if (i > 1) {
            theme::TextColoured(theme::kRaised, "/");
            ImGui::SameLine(0, 6);
            ImGui::SetCursorScreenPos({ImGui::GetCursorScreenPos().x, y});
        }
        ImVec2 at = ImGui::GetCursorScreenPos();
        const std::string &label = crumbs[i].first;
        ImGui::PushID(int(i));
        if (ImGui::InvisibleButton("crumb", ImGui::CalcTextSize(label.c_str())))
            dir_ = crumbs[i].second;
        bool last = i + 1 == crumbs.size();
        theme::TextAt(at, ImGui::IsItemHovered() ? theme::kSpark : last ? theme::kPaper : theme::kMuted, label.c_str());
        ImGui::PopID();
    }
    ImGui::PopClipRect();
    ImGui::SetCursorScreenPos({buttons_x, row.y});
    if (theme::Button("LOCK", can && !to_lock.empty()))
        host.Lock(to_lock);
    if (ImGui::IsItemHovered())
        ImGui::SetTooltip("lock the chosen files so nobody else submits them; ctrl-click chooses several");
    ImGui::SameLine(0, 12);
    if (theme::Button("UNLOCK", can && !to_unlock.empty()))
        host.Unlock(to_unlock, false);
    Gap(6);

    const float details_h = 156;
    float list_h = std::floor(ImGui::GetContentRegionAvail().y - details_h - 8);
    BeginList("dirs", {220, list_h});
    DrawDirTree(repo, host, "", "/", 0);
    EndList();
    ImGui::SameLine(0, 8);
    BeginList("files", {0, list_h});
    DrawFileList(repo, host);
    EndList();
    Gap(8);
}

void Explorer::DrawDirTree(model::Repo &repo, ExplorerHost &host, const std::string &dir, const std::string &name,
                           int depth) {
    auto listed = repo.dirs.find(dir);
    bool has_sub = listed == repo.dirs.end() ||
                   std::any_of(listed->second.begin(), listed->second.end(), [](const auto &e) { return e.dir; });
    bool open = depth == 0 || open_dirs_.count(dir);
    ImGui::PushID(("/" + dir).c_str());
    if (theme::Row("dir", dir_ == dir, kRowH)) {
        if (dir_ == dir && has_sub && depth > 0) {
            if (open)
                open_dirs_.erase(dir);
            else
                open_dirs_.insert(dir);
        } else {
            dir_ = dir;
            if (has_sub)
                open_dirs_.insert(dir);
        }
    }
    ImVec2 p = ImGui::GetItemRectMin();
    float x = p.x + 6 + depth * 12;
    if (has_sub && depth > 0)
        theme::TextAt({x, p.y + 2}, theme::kMuted, open ? "-" : "+");
    theme::FolderIcon({x + 12, p.y + 4}, dir_ == dir);
    theme::TextAt({x + 32, p.y + 2}, theme::kPaper, name.c_str(), ImGui::GetItemRectMax().x);
    ImGui::PopID();
    if (!open)
        return;
    if (listed == repo.dirs.end()) {
        if (repo.dir_state[dir] == model::Load::None)
            host.LoadDir(dir);
        return;
    }
    for (const auto &child : listed->second)
        if (child.dir)
            DrawDirTree(repo, host, child.path, child.name, depth + 1);
}

void Explorer::DrawFileList(model::Repo &repo, ExplorerHost &host) {
    float width = ImGui::GetContentRegionAvail().x;
    const float state_x = width - 120, size_right = state_x - 20;
    HeaderRow({{30, "NAME"}, {size_right - 32, "SIZE"}, {state_x, "STATE"}});
    auto listed = repo.dirs.find(dir_);
    if (listed == repo.dirs.end()) {
        auto error = repo.dir_errors.find(dir_);
        if (error != repo.dir_errors.end())
            Note(error->second.c_str(), theme::kRed);
        else
            Note("reading");
        return;
    }
    if (!dir_.empty()) {
        if (theme::Row("..", false, kRowH))
            dir_ = Parent(dir_);
        ImVec2 p = ImGui::GetItemRectMin();
        theme::FolderIcon({p.x + 8, p.y + 4}, false);
        theme::TextAt({p.x + 30, p.y + 2}, theme::kMuted, "..");
    }
    if (listed->second.empty())
        Note("empty");
    std::string open_dir;
    for (const auto &e : listed->second) {
        ImGui::PushID(e.name.c_str());
        if (theme::Row("entry", marked_.count(e.path) || selected_path_ == e.path, kRowH)) {
            selected_path_ = e.path;
            Choose(marked_, e.path);
        }
        bool hovered = ImGui::IsItemHovered();
        if (hovered && e.dir && ImGui::IsMouseDoubleClicked(ImGuiMouseButton_Left))
            open_dir = e.path;
        if (hovered && !e.lock.empty())
            ImGui::SetTooltip("locked by %s", e.lock_mine ? "you" : e.lock.c_str());
        ImVec2 p = ImGui::GetItemRectMin();
        float y = p.y + 2;
        if (e.dir)
            theme::FolderIcon({p.x + 8, p.y + 4}, false);
        else
            theme::FileIcon({p.x + 8, p.y + 4}, FileTint(e.name));
        theme::TextAt({p.x + 30, y}, e.change == model::Action::Delete ? theme::kMuted : theme::kPaper, e.name.c_str(),
                      p.x + size_right - 80);
        if (!e.dir && e.change != model::Action::Delete) {
            std::string size = model::Bytes(e.size);
            theme::TextAt({p.x + size_right - ImGui::CalcTextSize(size.c_str()).x, y}, theme::kMuted, size.c_str());
        }
        float tx = p.x + state_x;
        ImU32 colour = 0;
        if (const char *label = StateLabel(e.change, colour)) {
            theme::TagAt({tx, y}, label, colour);
            tx += theme::TagWidth(label) + 4;
        }
        if (!e.lock.empty())
            theme::TagAt({tx, y}, "LOCK", e.lock_mine ? theme::kBlue : theme::kRed);
        ImGui::PopID();
    }
    if (!open_dir.empty()) {
        dir_ = open_dir;
        open_dirs_.insert(open_dir);
        if (repo.dir_state[open_dir] == model::Load::None)
            host.LoadDir(open_dir);
    }
}

void Explorer::DrawFileDetails(const model::Workspace &ws, model::Repo &repo, ExplorerHost &host) {
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, {8, 4});
    BeginList("details", {0, 0}, {10, 8});
    const model::FileEntry *e = selected_path_.empty() ? nullptr : repo.FindEntry(selected_path_);
    std::string name = e ? e->name : dir_.empty() ? ws.name : BaseName(dir_);
    ImVec2 p = ImGui::GetCursorScreenPos();
    if (!e || e->dir)
        theme::FolderIcon({p.x, p.y + 2}, false);
    else
        theme::FileIcon({p.x, p.y + 2}, FileTint(e->name));
    ImGui::Indent(22);
    ImGui::TextUnformatted(name.c_str());
    ImGui::Unindent(22);

    std::string path = e ? e->path : dir_;
    theme::TextColoured(theme::kMuted, (ws.path + (path.empty() ? "" : "/" + path)).c_str());
    std::string facts;
    if (!e || e->dir) {
        auto listed = repo.dirs.find(e ? e->path : dir_);
        if (listed != repo.dirs.end())
            facts = std::to_string(listed->second.size()) + " items";
    } else {
        facts = e->change == model::Action::Delete ? "deleted here" : model::Bytes(e->size);
        ImU32 colour = 0;
        if (StateLabel(e->change, colour) && e->change != model::Action::Delete)
            facts += e->change == model::Action::Add ? "   new here" : "   changed here";
    }
    if (e && !e->lock.empty()) {
        const model::Lock *lock = repo.FindLock(e->path);
        std::string since = lock && lock->locked_at_ms ? " since " + model::Date(lock->locked_at_ms) : "";
        facts += "   locked by " + (e->lock_mine ? std::string("you") : e->lock) + since;
    }
    theme::TextColoured(theme::kMuted, facts.c_str());
    if (e && !e->dir && e->change != model::Action::Add) {
        Gap(4);
        theme::TextColoured(theme::kMuted, "HISTORY");
        auto history = repo.file_history.find(e->path);
        if (history == repo.file_history.end()) {
            if (!repo.file_history_loading.count(e->path))
                host.LoadFileHistory(e->path);
            Note("reading");
        } else {
            ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, {0, 0});
            for (const auto &rev : history->second) {
                ImGui::PushID(rev.signature.c_str());
                if (theme::Row("rev", false, kRowH)) {
                    SelectRevision(rev.signature);
                    tab_ = Tab::Graph;
                }
                ImVec2 r = ImGui::GetItemRectMin();
                Box({r.x + 4, r.y + 6}, {r.x + 12, r.y + 14}, BranchColour(repo, rev.branch));
                DrawRevisionLine(repo, rev, r.x + 20, r.y + 2, ImGui::GetItemRectMax().x);
                ImGui::PopID();
            }
            ImGui::PopStyleVar();
        }
    }
    EndList();
    ImGui::PopStyleVar();
}

// ---- History

void Explorer::DrawRevisionLine(const model::Repo &repo, const model::Revision &rev, float x, float y, float right) {
    const float author_x = right - 228, date_x = right - 140;
    std::string id = model::Short(rev.signature);
    theme::TextAt({x, y}, theme::kSpark, id.c_str());
    float mx = x + kRevW;
    for (const auto &b : repo.branches)
        if (b.head == rev.signature) {
            theme::TagAt({mx, y}, b.name.c_str(), b.colour);
            mx += theme::TagWidth(b.name.c_str()) + 6;
        }
    const char *message = rev.message.empty() ? (rev.parents.size() > 1 ? "(merge)" : "(no message)") : rev.message.c_str();
    theme::TextAt({mx, y}, rev.message.empty() ? theme::kMuted : theme::kPaper, message, author_x - 12);
    theme::TextAt({author_x, y}, theme::kMuted, rev.author.c_str(), date_x - 8);
    theme::TextAt({date_x, y}, theme::kMuted, model::Date(rev.timestamp_ms).c_str(), right);
}

void Explorer::DrawGraph(model::Repo &repo, ExplorerHost &host) {
    const float details_h = 176;
    float list_h = std::floor(ImGui::GetContentRegionAvail().y - details_h - 8);
    BeginList("graph", {0, list_h});
    const float graph_w = 10 + lanes_ * kLaneW;
    float width = ImGui::GetContentRegionAvail().x;
    HeaderRow({{graph_w, "REV"}, {graph_w + kRevW, "MESSAGE"}, {width - 228, "AUTHOR"}, {width - 140, "DATE"}});
    if (repo.history == model::Load::Loading && repo.revisions.empty())
        Note("reading");
    else if (repo.history == model::Load::Failed)
        Note(repo.history_error.c_str(), theme::kRed);
    else if (repo.revisions.empty())
        Note("no revisions");

    auto lane_x = [](ImVec2 p, int lane) { return std::floor(p.x + 10 + lane * kLaneW); };
    auto vline = [](float x, float y0, float y1, ImU32 c) { Box({x - 1, y0}, {x + 1, y1}, c); };
    auto hline = [](float x0, float x1, float y, ImU32 c) {
        Box({std::min(x0, x1) - 1, y - 1}, {std::max(x0, x1) + 1, y + 1}, c);
    };
    auto colour_of = [this, &repo](const std::string &signature) {
        const model::Revision *r = repo.FindRevision(signature);
        return r ? BranchColour(repo, r->branch) : theme::kMuted;
    };

    for (size_t i = 0; i < repo.revisions.size() && i < graph_.size(); ++i) {
        const model::Revision &rev = repo.revisions[i];
        const GraphRow &row = graph_[i];
        ImGui::PushID(rev.signature.c_str());
        bool selected = selected_rev_ == rev.signature;
        if (theme::Row("rev", selected, kRowH))
            SelectRevision(rev.signature);
        if (selected && scroll_to_rev_) {
            ImGui::SetScrollHereY(0.5f);
            scroll_to_rev_ = false;
        }
        ImVec2 p = ImGui::GetItemRectMin();
        float y0 = p.y, y1 = p.y + kRowH, yc = std::floor(p.y + kRowH / 2);
        float nx = lane_x(p, row.node);
        // Lanes passing straight through.
        for (size_t l = 0; l < row.before.size(); ++l)
            if (!row.before[l].empty() && row.before[l] != rev.signature && l < row.after.size() &&
                row.after[l] == row.before[l])
                vline(lane_x(p, int(l)), y0, y1, colour_of(row.before[l]));
        // Lines into this revision from its children, then out to its parents.
        ImU32 own = BranchColour(repo, rev.branch);
        for (int l : row.incoming) {
            vline(lane_x(p, l), y0, yc, own);
            hline(lane_x(p, l), nx, yc, own);
        }
        for (size_t k = 0; k < row.parents.size(); ++k) {
            auto [lane, first] = row.parents[k];
            ImU32 c = first ? own : colour_of(rev.parents[k]);
            hline(nx, lane_x(p, lane), yc, c);
            vline(lane_x(p, lane), yc, y1, c);
        }
        Box({nx - 5, yc - 5}, {nx + 5, yc + 5}, theme::kInk);
        Box({nx - 4, yc - 4}, {nx + 4, yc + 4}, own);
        if (rev.parents.size() > 1)
            Box({nx - 2, yc - 2}, {nx + 2, yc + 2}, theme::kInk); // merges are hollow
        DrawRevisionLine(repo, rev, p.x + graph_w, p.y + 2, ImGui::GetItemRectMax().x);
        ImGui::PopID();
    }
    EndList();
    Gap(8);
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, {8, 4});
    BeginList("details", {0, 0}, {10, 8});
    DrawRevisionDetails(repo, host);
    EndList();
    ImGui::PopStyleVar();
}

void Explorer::DrawChangeRow(const model::Change &change, float indent) {
    ImGui::PushID(change.path.c_str());
    if (theme::Row("change", false, kRowH))
        GoToFile(change.path);
    ImVec2 p = ImGui::GetItemRectMin();
    ImU32 colour;
    const char *label = ChangeLabel(change.action, colour);
    theme::TagAt({p.x + indent, p.y + 2}, label, colour);
    theme::FileIcon({p.x + indent + 20, p.y + 4}, FileTint(change.path));
    std::string text = change.from.empty() ? change.path : change.from + " -> " + change.path;
    theme::TextAt({p.x + indent + 40, p.y + 2}, change.action == model::Action::Delete ? theme::kMuted : theme::kPaper,
                  text.c_str(), ImGui::GetItemRectMax().x);
    ImGui::PopID();
}

void Explorer::DrawRevisionDetails(model::Repo &repo, ExplorerHost &host) {
    const model::Revision *rev = repo.FindRevision(selected_rev_);
    if (!rev)
        return;
    theme::TextColoured(theme::kSpark, model::Short(rev->signature).c_str());
    ImGui::SameLine(0, 12);
    if (const model::Branch *b = repo.FindBranch(rev->branch)) {
        theme::Tag(b->name.c_str(), b->colour);
        ImGui::SameLine(0, 12);
    }
    ImGui::TextUnformatted(rev->message.empty() ? "(no message)" : rev->message.c_str());
    std::string facts = "r" + std::to_string(rev->number) + "   " + rev->author + "   " + model::Date(rev->timestamp_ms) +
                        "   parents";
    for (const auto &parent : rev->parents)
        facts += " " + model::Short(parent);
    if (rev->parents.empty())
        facts += " -";
    theme::TextColoured(theme::kMuted, facts.c_str());
    Gap(4);
    theme::TextColoured(theme::kMuted, "CHANGES");
    auto changes = repo.revision_changes.find(rev->signature);
    if (changes == repo.revision_changes.end()) {
        if (!repo.revisions_loading.count(rev->signature))
            host.LoadRevision(rev->signature);
        Note("reading");
        return;
    }
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, {0, 0});
    for (const auto &change : changes->second)
        DrawChangeRow(change, 4);
    if (changes->second.empty())
        Note("no file changes");
    ImGui::PopStyleVar();
}

void Explorer::DrawTree(model::Repo &repo, ExplorerHost &host) {
    BeginList("tree", {0, 0});
    float width = ImGui::GetContentRegionAvail().x;
    HeaderRow({{24, "BRANCH / REV"}, {width - 228, "AUTHOR"}, {width - 140, "DATE"}});
    if (repo.history == model::Load::Loading && repo.branches.empty())
        Note("reading");
    for (const auto &b : repo.branches) {
        ImGui::PushID(b.id.c_str());
        bool open = open_branches_.count(b.id);
        if (theme::Row("branch", false, kRowH)) {
            if (open)
                open_branches_.erase(b.id);
            else
                open_branches_.insert(b.id);
        }
        ImVec2 p = ImGui::GetItemRectMin();
        int count = 0;
        for (const auto &rev : repo.revisions)
            count += rev.branch == b.id;
        theme::TextAt({p.x + 8, p.y + 2}, theme::kMuted, open ? "-" : "+");
        theme::TagAt({p.x + 24, p.y + 2}, b.name.c_str(), b.colour);
        std::string facts = std::to_string(count) + (count == 1 ? " revision   head " : " revisions   head ") + (b.head.empty() ? "-" : model::Short(b.head));
        if (b.current)
            facts += "   current";
        if (b.remote_only)
            facts += "   remote only";
        theme::TextAt({p.x + 36 + theme::TagWidth(b.name.c_str()), p.y + 2}, theme::kMuted, facts.c_str());

        if (open)
            for (const auto &rev : repo.revisions) {
                if (rev.branch != b.id)
                    continue;
                ImGui::PushID(rev.signature.c_str());
                bool rev_open = open_revisions_.count(rev.signature);
                if (theme::Row("rev", selected_rev_ == rev.signature, kRowH)) {
                    SelectRevision(rev.signature);
                    if (rev_open)
                        open_revisions_.erase(rev.signature);
                    else
                        open_revisions_.insert(rev.signature);
                }
                ImVec2 r = ImGui::GetItemRectMin();
                theme::TextAt({r.x + 28, r.y + 2}, theme::kMuted, rev_open ? "-" : "+");
                Box({r.x + 42, r.y + 6}, {r.x + 50, r.y + 14}, b.colour);
                if (rev.parents.size() > 1)
                    Box({r.x + 44, r.y + 8}, {r.x + 48, r.y + 12}, theme::kInk);
                DrawRevisionLine(repo, rev, r.x + 58, r.y + 2, ImGui::GetItemRectMax().x);
                if (rev_open) {
                    auto changes = repo.revision_changes.find(rev.signature);
                    if (changes == repo.revision_changes.end()) {
                        if (!repo.revisions_loading.count(rev.signature))
                            host.LoadRevision(rev.signature);
                    } else {
                        for (const auto &change : changes->second)
                            DrawChangeRow(change, 58);
                    }
                }
                ImGui::PopID();
            }
        ImGui::PopID();
    }
    EndList();
}

// ---- Changes

void Explorer::DrawChanges(const model::Workspace &ws, model::Repo &repo, ExplorerHost &host, bool connected) {
    if (repo.changes_state == model::Load::None)
        host.LoadChanges();
    bool busy = ws.state == "syncing";
    if (theme::Button("RESCAN", !busy))
        host.LoadChanges();
    ImGui::SameLine(0, 12);
    // Files someone else has locked stay out of the submit whatever is chosen.
    // Counted every frame over what may be tens of thousands of changes: no copies here.
    int checked = 0, blocked = 0;
    bool lockable = false;
    auto can_lock = [](const model::Change &c) { return c.lock.empty() && c.action != model::Action::Delete; };
    const bool none_unchecked = repo.unchecked.empty();
    for (const auto &c : repo.changes) {
        bool on = !c.Blocked() && (none_unchecked || !repo.unchecked.count(c.path));
        checked += on;
        blocked += c.Blocked();
        lockable = lockable || (on && can_lock(c));
    }
    if (theme::Button("ALL", !repo.changes.empty()))
        repo.unchecked.clear();
    ImGui::SameLine(0, 12);
    if (theme::Button("NONE", !repo.changes.empty()))
        for (const auto &c : repo.changes)
            repo.unchecked.insert(c.path);
    ImGui::SameLine(0, 12);
    if (theme::Button("LOCK", connected && !busy && ws.signed_in && lockable)) {
        std::vector<std::string> to_lock;
        for (const auto &c : repo.changes)
            if (!c.Blocked() && !repo.unchecked.count(c.path) && can_lock(c))
                to_lock.push_back(c.path);
        host.Lock(to_lock);
    }
    if (ImGui::IsItemHovered())
        ImGui::SetTooltip("lock the chosen files nobody holds yet");
    ImGui::SameLine(0, 16);
    ImGui::AlignTextToFramePadding();
    std::string count = std::to_string(checked) + "/" + std::to_string(repo.changes.size()) + " chosen";
    if (blocked)
        count += ", " + std::to_string(blocked) + " locked by others";
    theme::TextColoured(blocked ? theme::kSpark : theme::kMuted, count.c_str());
    Gap(6);

    const float compose_h = 128;
    float list_h = std::floor(ImGui::GetContentRegionAvail().y - compose_h - 8);
    BeginList("changes", {0, list_h});
    float width = ImGui::GetContentRegionAvail().x;
    HeaderRow({{30, "FILE"}, {width - 80, "STATE"}});
    if (repo.changes_state == model::Load::Loading && repo.changes.empty())
        Note("scanning");
    else if (repo.changes.empty())
        Note(ws.ahead ? "nothing changed here; unpushed revisions remain" : "nothing changed here");
    // Only the rows in view are drawn: a first import lists every file in the tree.
    ImGuiListClipper clipper;
    clipper.Begin(int(repo.changes.size()), kRowH);
    while (clipper.Step())
    for (int i = clipper.DisplayStart; i < clipper.DisplayEnd; ++i) {
        const model::Change &c = repo.changes[size_t(i)];
        ImGui::PushID(c.path.c_str());
        bool on = !repo.unchecked.count(c.path) && !c.Blocked();
        if (theme::Row("change", false, kRowH) && !c.Blocked()) {
            if (on)
                repo.unchecked.insert(c.path);
            else
                repo.unchecked.erase(c.path);
            on = !on;
        }
        bool hovered = ImGui::IsItemHovered();
        if (hovered && ImGui::IsMouseDoubleClicked(ImGuiMouseButton_Left))
            GoToFile(c.path);
        if (hovered && c.Blocked())
            ImGui::SetTooltip("locked by %s; SUBMIT leaves it out until the lock is released", c.lock.c_str());
        ImVec2 p = ImGui::GetItemRectMin();
        PixelCheck({p.x + 8, p.y + 4}, on, !c.Blocked());
        float text_right = p.x + width - 90;
        if (!c.lock.empty()) {
            std::string tag = c.lock_mine ? "LOCK" : "LOCKED BY " + c.lock;
            float tag_x = std::floor(p.x + width - 90 - theme::TagWidth(tag.c_str()));
            theme::TagAt({tag_x, p.y + 2}, tag.c_str(), c.lock_mine ? theme::kBlue : theme::kRed);
            text_right = tag_x - 10;
        }
        std::string text = c.from.empty() ? c.path : c.from + " -> " + c.path;
        theme::TextAt({p.x + 30, p.y + 2}, on ? theme::kPaper : theme::kMuted, text.c_str(), text_right);
        ImU32 colour = 0;
        if (const char *label = StateLabel(c.action, colour))
            theme::TagAt({p.x + width - 80, p.y + 2}, label, colour);
        if (c.conflict)
            theme::TagAt({p.x + width - 40, p.y + 2}, "!", theme::kRed);
        ImGui::PopID();
    }
    EndList();
    Gap(8);

    theme::TextColoured(theme::kMuted, "MESSAGE");
    float column_w = std::max(theme::ButtonWidth("SUBMIT"), CheckBoxWidth("KEEP LOCKS"));
    ImGui::PushStyleColor(ImGuiCol_FrameBg, theme::kInk);
    ImGui::InputTextMultiline("##message", message_, sizeof message_,
                              {ImGui::GetContentRegionAvail().x - column_w - 12, compose_h - 32});
    ImGui::PopStyleColor();
    ImGui::SameLine(0, 12);
    const ImVec2 column = ImGui::GetCursorScreenPos();
    bool has_message = message_[0] != 0;
    bool can_submit = connected && !busy && ws.signed_in && checked > 0 && has_message;
    bool can_push = connected && !busy && ws.signed_in && repo.changes.empty() && ws.ahead;
    if (can_push) {
        if (theme::Button("PUSH", true, true))
            host.Submit("", {}, false);
    } else if (theme::Button("SUBMIT", can_submit, true)) {
        std::vector<std::string> paths;
        for (const auto &c : repo.changes)
            if (!repo.unchecked.count(c.path) && !c.Blocked())
                paths.push_back(c.path);
        host.Submit(message_, paths, keep_locks_);
    }
    ImGui::SetCursorScreenPos({column.x, column.y + ImGui::GetFrameHeight() + 10});
    CheckBox("KEEP LOCKS", keep_locks_, !can_push);
    if (ImGui::IsItemHovered())
        ImGui::SetTooltip("hold your locks on the submitted files; otherwise SUBMIT releases them");
}

// ---- Locks

void Explorer::DrawLocks(const model::Workspace &ws, model::Repo &repo, ExplorerHost &host, bool connected) {
    if (repo.locks_state == model::Load::None)
        host.LoadLocks();
    std::vector<std::string> mine, theirs;
    for (const auto &l : repo.locks)
        if (lock_marked_.count(l.path))
            (l.mine ? mine : theirs).push_back(l.path);
    bool can = connected && ws.signed_in && ws.state != "syncing";
    if (theme::Button("REFRESH", repo.locks_state != model::Load::Loading))
        host.LoadLocks();
    ImGui::SameLine(0, 12);
    if (theme::Button("UNLOCK", can && !mine.empty()))
        host.Unlock(mine, false);
    ImGui::SameLine(0, 12);
    if (theme::Button("FORCE UNLOCK", can && !theirs.empty()))
        host.Unlock(theirs, true);
    if (ImGui::IsItemHovered())
        ImGui::SetTooltip("release other people's locks; the server allows it to repository admins");
    ImGui::SameLine(0, 16);
    ImGui::AlignTextToFramePadding();
    std::string branch = repo.locks_branch.empty() ? ws.branch : repo.locks_branch;
    size_t yours = std::count_if(repo.locks.begin(), repo.locks.end(), [](const model::Lock &l) { return l.mine; });
    std::string count = std::to_string(repo.locks.size()) + " on " + branch + ", " + std::to_string(yours) + " yours";
    theme::TextColoured(theme::kMuted, count.c_str());
    Gap(6);

    BeginList("locks", {0, 0});
    float width = ImGui::GetContentRegionAvail().x;
    const float owner_x = std::floor(width * 0.55f), since_x = width - 140;
    HeaderRow({{30, "FILE"}, {owner_x, "HELD BY"}, {since_x, "SINCE"}});
    if (repo.locks_state == model::Load::Failed)
        Note(repo.locks_error.c_str(), theme::kRed);
    else if (repo.locks.empty())
        Note(repo.locks_state == model::Load::Ready ? "nobody holds a lock on this branch" : "reading");
    for (const auto &l : repo.locks) {
        ImGui::PushID(l.path.c_str());
        if (theme::Row("lock", lock_marked_.count(l.path) > 0, kRowH))
            Choose(lock_marked_, l.path);
        if (ImGui::IsItemHovered() && ImGui::IsMouseDoubleClicked(ImGuiMouseButton_Left))
            GoToFile(l.path);
        ImVec2 p = ImGui::GetItemRectMin();
        ImU32 colour = l.mine ? theme::kBlue : theme::kRed;
        Box({p.x + 10, p.y + 6}, {p.x + 18, p.y + 14}, colour);
        theme::TextAt({p.x + 30, p.y + 2}, theme::kPaper, l.path.c_str(), p.x + owner_x - 12);
        theme::TextAt({p.x + owner_x, p.y + 2}, l.mine ? theme::kBlue : theme::kPaper,
                      l.mine ? "you" : l.owner.c_str(), p.x + since_x - 12);
        std::string since = model::Date(l.locked_at_ms);
        theme::TextAt({p.x + since_x, p.y + 2}, theme::kMuted, since.c_str());
        ImGui::PopID();
    }
    EndList();
}
