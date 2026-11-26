#include "explorer.hpp"

#include "theme.hpp"

#include <algorithm>
#include <cmath>
#include <cstdio>

namespace {

constexpr float kRowH = 20;   // list rows: one text line and 2 px above and below
constexpr float kLaneW = 14;  // graph lane spacing
constexpr float kRevW = 72;   // the revision id column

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

std::string Size(uint64_t bytes) {
    char out[32];
    if (bytes < 1024)
        std::snprintf(out, sizeof out, "%llu B", (unsigned long long)bytes);
    else if (bytes < 1024 * 1024)
        std::snprintf(out, sizeof out, "%.1f KB", bytes / 1024.0);
    else
        std::snprintf(out, sizeof out, "%.1f MB", bytes / (1024.0 * 1024.0));
    return out;
}

ImU32 FileTint(const std::string &name) {
    auto ends = [&name](const char *suffix) {
        size_t n = std::char_traits<char>::length(suffix);
        return name.size() >= n && name.compare(name.size() - n, n, suffix) == 0;
    };
    if (ends(".cpp") || ends(".h"))
        return theme::kGreen;
    if (ends(".png") || ends(".fbx"))
        return theme::kBlue;
    if (ends(".umap"))
        return theme::kForge;
    if (ends(".ogg") || ends(".wav"))
        return theme::kSpark;
    return theme::kMuted;
}

std::string Parent(const std::string &path) {
    size_t slash = path.rfind('/');
    return slash == std::string::npos ? std::string() : path.substr(0, slash);
}

const char *ChangeLabel(char kind, ImU32 &colour) {
    switch (kind) {
    case 'A': colour = theme::kGreen; return "A";
    case 'D': colour = theme::kRed; return "D";
    default: colour = theme::kSpark; return "M";
    }
}

} // namespace

Explorer::Explorer() : repo_(sample::Get()) {
    // Lane layout, newest first: each lane holds the revision it is waiting to reach.
    std::vector<std::string> lanes;
    auto free_lane = [&lanes] {
        for (size_t i = 0; i < lanes.size(); ++i)
            if (lanes[i].empty())
                return int(i);
        lanes.emplace_back();
        return int(lanes.size() - 1);
    };
    for (const auto &rev : repo_.revisions) {
        GraphRow row;
        row.before = lanes;
        row.node = -1;
        for (size_t i = 0; i < lanes.size(); ++i)
            if (lanes[i] == rev.id) {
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

    selected_rev_ = repo_.FindBranch(repo_.current_branch)->head;
    open_branches_.insert(repo_.current_branch);
    open_dirs_ = {"Content", "Source", "Source/Game"};
    dir_ = "Source/Game";
    selected_path_ = "Source/Game/player.cpp";
}

void Explorer::SetTab(const std::string &name) {
    if (name == "graph")
        tab_ = Tab::Graph;
    else if (name == "tree")
        tab_ = Tab::Tree;
    else
        tab_ = Tab::Files;
}

ImU32 Explorer::BranchColour(const std::string &branch) const {
    const sample::Branch *b = repo_.FindBranch(branch);
    return b ? b->colour : theme::kMuted;
}

void Explorer::GoToFile(const std::string &path) {
    if (!repo_.FindEntry(path))
        return;
    dir_ = Parent(path);
    for (std::string d = dir_; !d.empty(); d = Parent(d))
        open_dirs_.insert(d);
    selected_path_ = path;
    tab_ = Tab::Files;
}

void Explorer::SelectRevision(const std::string &id) {
    selected_rev_ = id;
    scroll_to_rev_ = true;
}

void Explorer::DrawBranches() {
    theme::TextColoured(theme::kMuted, "BRANCHES");
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, {0, 0});
    for (const auto &b : repo_.branches) {
        ImGui::PushID(b.name.c_str());
        if (theme::Row("branch", tab_ != Tab::Files && selected_rev_ == b.head, kRowH)) {
            SelectRevision(b.head);
            open_branches_.insert(b.name);
            if (tab_ == Tab::Files)
                tab_ = Tab::Graph;
        }
        ImVec2 p = ImGui::GetItemRectMin();
        Box({p.x + 8, p.y + 6}, {p.x + 16, p.y + 14}, b.colour);
        theme::TextAt({p.x + 24, p.y + 2}, theme::kPaper, b.name.c_str(), ImGui::GetItemRectMax().x - 20);
        if (b.name == repo_.current_branch)
            theme::TextAt({ImGui::GetItemRectMax().x - 16, p.y + 2}, theme::kForge, "*");
        ImGui::PopID();
    }
    ImGui::PopStyleVar();
}

bool Explorer::Draw(const WorkspaceView &ws) {
    // The workspace bar: name, branch and head on the left, sync on the right.
    ImVec2 p = ImGui::GetCursorScreenPos();
    float right = p.x + ImGui::GetContentRegionAvail().x;
    float x = p.x, y = p.y + 4;
    theme::TextAt({x, y}, theme::kPaper, ws.name.c_str());
    x += ImGui::CalcTextSize(ws.name.c_str()).x + 12;
    const sample::Branch *current = repo_.FindBranch(repo_.current_branch);
    theme::TagAt({x, y}, current->name.c_str(), current->colour);
    x += theme::TagWidth(current->name.c_str()) + 8;
    theme::TextAt({x, y}, theme::kMuted, current->head.c_str());

    float sync_x = std::floor(right - theme::ButtonWidth("SYNC"));
    if (ws.syncing) {
        const float bar = 160;
        ImGui::SetCursorScreenPos({sync_x - 12 - bar, p.y + 5});
        theme::Progress(ws.progress < 0 ? 0 : ws.progress, bar);
        float mw = ImGui::CalcTextSize(ws.message.c_str()).x;
        theme::TextAt({sync_x - 24 - bar - mw, y}, theme::kMuted, ws.message.c_str());
    }
    ImGui::SetCursorScreenPos({sync_x, p.y});
    bool sync = theme::Button("SYNC", ws.can_sync && !ws.syncing, true);
    ImGui::SetCursorScreenPos({p.x, p.y + ImGui::GetFrameHeight() + 2 + 10});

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
    ImVec2 tabs = ImGui::GetItemRectMin();
    theme::TagAt({right - theme::TagWidth("SAMPLE DATA"), tabs.y + 4}, "SAMPLE DATA", theme::kSpark);
    ImGui::PopStyleVar();

    ImGui::PushStyleColor(ImGuiCol_ChildBg, theme::kPanel);
    ImGui::PushStyleVar(ImGuiStyleVar_WindowPadding, {8, 8});
    ImGui::BeginChild("panel", {0, 0}, ImGuiChildFlags_Borders);
    switch (tab_) {
    case Tab::Files: DrawFiles(); break;
    case Tab::Graph: DrawGraph(); break;
    case Tab::Tree: DrawTree(); break;
    }
    ImGui::EndChild();
    ImGui::PopStyleVar();
    ImGui::PopStyleColor();
    return sync;
}

// ---- Files

void Explorer::DrawFiles() {
    DrawBreadcrumbs();
    const float details_h = 156;
    float list_h = std::floor(ImGui::GetContentRegionAvail().y - details_h - 8);
    BeginList("dirs", {220, list_h});
    DrawDirTree(repo_.root, 0);
    EndList();
    ImGui::SameLine(0, 8);
    BeginList("files", {0, list_h});
    DrawFileList();
    EndList();
    Gap(8);
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, {8, 4});
    BeginList("details", {0, 0}, {10, 8});
    DrawFileDetails();
    EndList();
    ImGui::PopStyleVar();
}

void Explorer::DrawBreadcrumbs() {
    if (theme::Button("UP", !dir_.empty()))
        dir_ = Parent(dir_);
    float y = ImGui::GetItemRectMin().y + 4;
    std::vector<std::pair<std::string, std::string>> crumbs = {{repo_.name, ""}};
    for (std::string d = dir_; !d.empty(); d = Parent(d))
        crumbs.insert(crumbs.begin() + 1, {d.substr(d.rfind('/') + 1), d});
    for (size_t i = 0; i < crumbs.size(); ++i) {
        ImGui::SameLine(0, i ? 6 : 14);
        ImGui::SetCursorScreenPos({ImGui::GetCursorScreenPos().x, y});
        if (i) {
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
    Gap(6);
}

void Explorer::DrawDirTree(const sample::Entry &dir, int depth) {
    bool has_sub = std::any_of(dir.children.begin(), dir.children.end(), [](const auto &c) { return c.dir; });
    bool open = depth == 0 || open_dirs_.count(dir.path);
    ImGui::PushID(("/" + dir.path).c_str());
    if (theme::Row("dir", dir_ == dir.path, kRowH)) {
        if (dir_ == dir.path && has_sub && depth > 0) {
            if (open)
                open_dirs_.erase(dir.path);
            else
                open_dirs_.insert(dir.path);
        } else {
            dir_ = dir.path;
            if (has_sub)
                open_dirs_.insert(dir.path);
        }
    }
    ImVec2 p = ImGui::GetItemRectMin();
    float x = p.x + 6 + depth * 12;
    if (has_sub && depth > 0)
        theme::TextAt({x, p.y + 2}, theme::kMuted, open ? "-" : "+");
    theme::FolderIcon({x + 12, p.y + 4}, dir_ == dir.path);
    theme::TextAt({x + 32, p.y + 2}, theme::kPaper, dir.name.c_str(), ImGui::GetItemRectMax().x);
    ImGui::PopID();
    if (open)
        for (const auto &child : dir.children)
            if (child.dir)
                DrawDirTree(child, depth + 1);
}

void Explorer::DrawFileList() {
    const sample::Entry *dir = repo_.FindEntry(dir_);
    if (!dir)
        return;
    float width = ImGui::GetContentRegionAvail().x;
    const float state_x = width - 120, rev_x = state_x - 80, size_right = rev_x - 20;
    HeaderRow({{30, "NAME"}, {size_right - 32, "SIZE"}, {rev_x, "REV"}, {state_x, "STATE"}});

    if (!dir_.empty()) {
        if (theme::Row("..", false, kRowH))
            dir_ = Parent(dir_);
        ImVec2 p = ImGui::GetItemRectMin();
        theme::FolderIcon({p.x + 8, p.y + 4}, false);
        theme::TextAt({p.x + 30, p.y + 2}, theme::kMuted, "..");
    }
    for (const auto &e : dir->children) {
        ImGui::PushID(e.name.c_str());
        if (theme::Row("entry", selected_path_ == e.path, kRowH))
            selected_path_ = e.path;
        bool hovered = ImGui::IsItemHovered();
        if (hovered && e.dir && ImGui::IsMouseDoubleClicked(ImGuiMouseButton_Left)) {
            dir_ = e.path;
            open_dirs_.insert(e.path);
        }
        if (hovered && !e.lock_owner.empty())
            ImGui::SetTooltip("locked by %s", e.lock_owner.c_str());
        ImVec2 p = ImGui::GetItemRectMin();
        float y = p.y + 2;
        if (e.dir)
            theme::FolderIcon({p.x + 8, p.y + 4}, false);
        else
            theme::FileIcon({p.x + 8, p.y + 4}, FileTint(e.name));
        theme::TextAt({p.x + 30, y}, theme::kPaper, e.name.c_str(), p.x + size_right - 80);
        if (!e.dir) {
            std::string size = Size(e.size);
            theme::TextAt({p.x + size_right - ImGui::CalcTextSize(size.c_str()).x, y}, theme::kMuted, size.c_str());
        }
        theme::TextAt({p.x + rev_x, y}, theme::kMuted, e.revision.empty() ? "" : e.revision.c_str());
        float tx = p.x + state_x;
        if (e.local == 'M' || e.local == 'A') {
            const char *label = e.local == 'M' ? "MOD" : "NEW";
            theme::TagAt({tx, y}, label, e.local == 'M' ? theme::kSpark : theme::kGreen);
            tx += theme::TagWidth(label) + 4;
        }
        if (!e.lock_owner.empty())
            theme::TagAt({tx, y}, "LOCK", e.lock_owner == "you" ? theme::kBlue : theme::kRed);
        ImGui::PopID();
    }
}

void Explorer::DrawFileDetails() {
    const sample::Entry *e = repo_.FindEntry(selected_path_.empty() ? dir_ : selected_path_);
    if (!e)
        e = &repo_.root;
    ImVec2 p = ImGui::GetCursorScreenPos();
    if (e->dir)
        theme::FolderIcon({p.x, p.y + 2}, false);
    else
        theme::FileIcon({p.x, p.y + 2}, FileTint(e->name));
    ImGui::Indent(22);
    ImGui::TextUnformatted(e->name.c_str());
    ImGui::Unindent(22);

    std::string path = repo_.name + (e->path.empty() ? "" : "/" + e->path);
    theme::TextColoured(theme::kMuted, path.c_str());
    std::string facts;
    if (e->dir) {
        facts = std::to_string(e->children.size()) + " items";
    } else {
        facts = Size(e->size) + "   rev " + (e->revision.empty() ? "-" : e->revision);
        if (e->local == 'M')
            facts += "   modified";
        if (e->local == 'A')
            facts += "   added";
        if (!e->lock_owner.empty())
            facts += "   locked by " + e->lock_owner;
    }
    theme::TextColoured(theme::kMuted, facts.c_str());
    if (e->dir)
        return;

    Gap(4);
    theme::TextColoured(theme::kMuted, "HISTORY");
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, {0, 0});
    for (const auto &rev : repo_.revisions) {
        bool touches = std::any_of(rev.changes.begin(), rev.changes.end(),
                                   [&](const sample::Change &c) { return c.path == e->path; });
        if (!touches)
            continue;
        ImGui::PushID(rev.id.c_str());
        if (theme::Row("rev", false, kRowH)) {
            SelectRevision(rev.id);
            tab_ = Tab::Graph;
        }
        ImVec2 r = ImGui::GetItemRectMin();
        Box({r.x + 4, r.y + 6}, {r.x + 12, r.y + 14}, BranchColour(rev.branch));
        DrawRevisionLine(rev, r.x + 20, r.y + 2, ImGui::GetItemRectMax().x);
        ImGui::PopID();
    }
    ImGui::PopStyleVar();
}

// ---- History

void Explorer::DrawRevisionLine(const sample::Revision &rev, float x, float y, float right) {
    const float author_x = right - 168, date_x = right - 100;
    theme::TextAt({x, y}, theme::kSpark, rev.id.c_str());
    float mx = x + kRevW;
    for (const auto &b : repo_.branches)
        if (b.head == rev.id) {
            theme::TagAt({mx, y}, b.name.c_str(), b.colour);
            mx += theme::TagWidth(b.name.c_str()) + 6;
        }
    theme::TextAt({mx, y}, theme::kPaper, rev.message.c_str(), author_x - 12);
    theme::TextAt({author_x, y}, theme::kMuted, rev.author.c_str(), date_x - 8);
    theme::TextAt({date_x, y}, theme::kMuted, rev.date.c_str(), right);
}

void Explorer::DrawGraph() {
    const float details_h = 176;
    float list_h = std::floor(ImGui::GetContentRegionAvail().y - details_h - 8);
    BeginList("graph", {0, list_h});
    const float graph_w = 10 + lanes_ * kLaneW;
    float width = ImGui::GetContentRegionAvail().x;
    HeaderRow({{graph_w, "REV"}, {graph_w + kRevW, "MESSAGE"}, {width - 168, "AUTHOR"}, {width - 100, "DATE"}});

    auto lane_x = [](ImVec2 p, int lane) { return std::floor(p.x + 10 + lane * kLaneW); };
    auto vline = [](float x, float y0, float y1, ImU32 c) { Box({x - 1, y0}, {x + 1, y1}, c); };
    auto hline = [](float x0, float x1, float y, ImU32 c) {
        Box({std::min(x0, x1) - 1, y - 1}, {std::max(x0, x1) + 1, y + 1}, c);
    };
    auto colour_of = [this](const std::string &id) {
        const sample::Revision *r = repo_.FindRevision(id);
        return r ? BranchColour(r->branch) : theme::kMuted;
    };

    for (size_t i = 0; i < repo_.revisions.size(); ++i) {
        const sample::Revision &rev = repo_.revisions[i];
        const GraphRow &row = graph_[i];
        ImGui::PushID(rev.id.c_str());
        bool selected = selected_rev_ == rev.id;
        if (theme::Row("rev", selected, kRowH))
            SelectRevision(rev.id);
        if (selected && scroll_to_rev_) {
            ImGui::SetScrollHereY(0.5f);
            scroll_to_rev_ = false;
        }
        ImVec2 p = ImGui::GetItemRectMin();
        float y0 = p.y, y1 = p.y + kRowH, yc = std::floor(p.y + kRowH / 2);
        float nx = lane_x(p, row.node);
        // Lanes passing straight through.
        for (size_t l = 0; l < row.before.size(); ++l)
            if (!row.before[l].empty() && row.before[l] != rev.id && l < row.after.size() &&
                row.after[l] == row.before[l])
                vline(lane_x(p, int(l)), y0, y1, colour_of(row.before[l]));
        // Lines into this revision from its children, then out to its parents.
        ImU32 own = BranchColour(rev.branch);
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
        DrawRevisionLine(rev, p.x + graph_w, p.y + 2, ImGui::GetItemRectMax().x);
        ImGui::PopID();
    }
    EndList();
    Gap(8);
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, {8, 4});
    BeginList("details", {0, 0}, {10, 8});
    DrawRevisionDetails();
    EndList();
    ImGui::PopStyleVar();
}

void Explorer::DrawChangeRow(const sample::Change &change, float indent) {
    ImGui::PushID(change.path.c_str());
    if (theme::Row("change", false, kRowH))
        GoToFile(change.path);
    ImVec2 p = ImGui::GetItemRectMin();
    ImU32 colour;
    const char *label = ChangeLabel(change.kind, colour);
    theme::TagAt({p.x + indent, p.y + 2}, label, colour);
    theme::FileIcon({p.x + indent + 20, p.y + 4}, FileTint(change.path));
    theme::TextAt({p.x + indent + 40, p.y + 2}, change.kind == 'D' ? theme::kMuted : theme::kPaper,
                  change.path.c_str(), ImGui::GetItemRectMax().x);
    ImGui::PopID();
}

void Explorer::DrawRevisionDetails() {
    const sample::Revision *rev = repo_.FindRevision(selected_rev_);
    if (!rev)
        return;
    theme::TextColoured(theme::kSpark, rev->id.c_str());
    ImGui::SameLine(0, 12);
    theme::Tag(rev->branch.c_str(), BranchColour(rev->branch));
    ImGui::SameLine(0, 12);
    ImGui::TextUnformatted(rev->message.c_str());
    std::string facts = rev->author + "   " + rev->date + "   parents";
    for (const auto &parent : rev->parents)
        facts += " " + parent;
    if (rev->parents.empty())
        facts += " -";
    theme::TextColoured(theme::kMuted, facts.c_str());
    Gap(4);
    theme::TextColoured(theme::kMuted, "CHANGES");
    ImGui::PushStyleVar(ImGuiStyleVar_ItemSpacing, {0, 0});
    for (const auto &change : rev->changes)
        DrawChangeRow(change, 4);
    ImGui::PopStyleVar();
}

void Explorer::DrawTree() {
    BeginList("tree", {0, 0});
    float width = ImGui::GetContentRegionAvail().x;
    HeaderRow({{24, "BRANCH / REV"}, {width - 168, "AUTHOR"}, {width - 100, "DATE"}});
    for (const auto &b : repo_.branches) {
        ImGui::PushID(b.name.c_str());
        bool open = open_branches_.count(b.name);
        if (theme::Row("branch", false, kRowH)) {
            if (open)
                open_branches_.erase(b.name);
            else
                open_branches_.insert(b.name);
        }
        ImVec2 p = ImGui::GetItemRectMin();
        int count = 0;
        for (const auto &rev : repo_.revisions)
            count += rev.branch == b.name;
        theme::TextAt({p.x + 8, p.y + 2}, theme::kMuted, open ? "-" : "+");
        theme::TagAt({p.x + 24, p.y + 2}, b.name.c_str(), b.colour);
        std::string facts = std::to_string(count) + " revisions   head " + b.head;
        if (b.name == repo_.current_branch)
            facts += "   current";
        theme::TextAt({p.x + 36 + theme::TagWidth(b.name.c_str()), p.y + 2}, theme::kMuted, facts.c_str());

        if (open)
            for (const auto &rev : repo_.revisions) {
                if (rev.branch != b.name)
                    continue;
                ImGui::PushID(rev.id.c_str());
                bool rev_open = open_revisions_.count(rev.id);
                if (theme::Row("rev", selected_rev_ == rev.id, kRowH)) {
                    SelectRevision(rev.id);
                    if (rev_open)
                        open_revisions_.erase(rev.id);
                    else
                        open_revisions_.insert(rev.id);
                }
                ImVec2 r = ImGui::GetItemRectMin();
                theme::TextAt({r.x + 28, r.y + 2}, theme::kMuted, rev_open ? "-" : "+");
                Box({r.x + 42, r.y + 6}, {r.x + 50, r.y + 14}, b.colour);
                if (rev.parents.size() > 1)
                    Box({r.x + 44, r.y + 8}, {r.x + 48, r.y + 12}, theme::kInk);
                DrawRevisionLine(rev, r.x + 58, r.y + 2, ImGui::GetItemRectMax().x);
                if (rev_open)
                    for (const auto &change : rev.changes)
                        DrawChangeRow(change, 58);
                ImGui::PopID();
            }
        ImGui::PopID();
    }
    EndList();
}
