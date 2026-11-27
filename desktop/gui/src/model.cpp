#include "model.hpp"

#include "theme.hpp"

#include <cstdio>
#include <ctime>

namespace model {

Action ParseAction(const std::string &text) {
    if (text == "add")
        return Action::Add;
    if (text == "modify")
        return Action::Modify;
    if (text == "delete")
        return Action::Delete;
    if (text == "move")
        return Action::Move;
    if (text == "copy")
        return Action::Copy;
    return Action::None;
}

void Repo::Reset() {
    ++generation;
    history = Load::None;
    history_error.clear();
    branches.clear();
    revisions.clear();
    dirs.clear();
    dir_state.clear();
    dir_errors.clear();
    file_history.clear();
    file_history_loading.clear();
    changes_state = Load::None;
    changes.clear();
    locks_state = Load::None;
    locks_error.clear();
    locks.clear();
}

void Repo::ResetLocks() {
    // Keeps the generation, so answers already on their way to other views still land.
    dirs.clear();
    dir_state.clear();
    dir_errors.clear();
    if (changes_state != Load::Loading)
        changes_state = Load::None;
    if (locks_state != Load::Loading)
        locks_state = Load::None;
}

const Lock *Repo::FindLock(const std::string &path) const {
    for (const auto &l : locks)
        if (l.path == path)
            return &l;
    return nullptr;
}

const Revision *Repo::FindRevision(const std::string &signature) const {
    for (const auto &r : revisions)
        if (r.signature == signature)
            return &r;
    return nullptr;
}

const Branch *Repo::FindBranch(const std::string &id) const {
    for (const auto &b : branches)
        if (b.id == id)
            return &b;
    return nullptr;
}

const Branch *Repo::CurrentBranch() const {
    for (const auto &b : branches)
        if (b.current)
            return &b;
    return branches.empty() ? nullptr : &branches.front();
}

const FileEntry *Repo::FindEntry(const std::string &path) const {
    size_t slash = path.rfind('/');
    std::string dir = slash == std::string::npos ? std::string() : path.substr(0, slash);
    auto it = dirs.find(dir);
    if (it == dirs.end())
        return nullptr;
    for (const auto &e : it->second)
        if (e.path == path)
            return &e;
    return nullptr;
}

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
        w.branch = item["branch"].str();
        w.signature = item["signature"].str();
        w.error = item["error"].str();
        w.revision = uint64_t(item["revision"].num());
        w.changes = uint64_t(item["changes"].num());
        w.ahead = item["ahead"].boolean();
        w.behind = item["behind"].boolean();
        w.online = item["online"].boolean();
        w.signed_in = item["signed_in"].boolean();
        w.warning = item["warning"].str();
        w.interval_s = uint64_t(item["interval_s"].num(300));
        w.lock_on_edit = item["lock_on_edit"].boolean();
        for (const auto &old : previous)
            if (old.id == w.id)
                w.activity = old.activity;
        out.push_back(std::move(w));
    }
    return out;
}

std::vector<Change> ParseChanges(const json::Value &list) {
    std::vector<Change> out;
    for (const auto &item : list.items()) {
        Change c;
        c.path = item["path"].str();
        c.from = item["from"].str();
        c.action = ParseAction(item["action"].str());
        c.staged = item["staged"].boolean();
        c.conflict = item["conflict"].boolean();
        c.lock = item["lock"].str();
        c.lock_mine = item["lock_mine"].boolean();
        out.push_back(std::move(c));
    }
    return out;
}

std::vector<Branch> ParseBranches(const json::Value &list) {
    static const ImU32 palette[] = {theme::kForge, theme::kBlue, theme::kGreen, theme::kSpark, theme::kRed, theme::kMuted};
    std::vector<Branch> out;
    for (const auto &item : list.items()) {
        Branch b;
        b.id = item["id"].str();
        b.name = item["name"].str();
        b.head = item["head"].str();
        b.current = item["current"].boolean();
        b.remote_only = item["remote_only"].boolean();
        b.colour = palette[out.size() % (sizeof palette / sizeof palette[0])];
        out.push_back(std::move(b));
    }
    return out;
}

std::vector<Revision> ParseRevisions(const json::Value &list) {
    std::vector<Revision> out;
    for (const auto &item : list.items()) {
        Revision r;
        r.signature = item["signature"].str();
        r.branch = item["branch"].str();
        r.message = item["message"].str();
        r.author = item["author"].str();
        r.number = uint64_t(item["number"].num());
        r.timestamp_ms = uint64_t(item["timestamp_ms"].num());
        for (const auto &parent : item["parents"].items())
            r.parents.push_back(parent.str());
        out.push_back(std::move(r));
    }
    return out;
}

std::vector<FileEntry> ParseEntries(const json::Value &list) {
    std::vector<FileEntry> out;
    for (const auto &item : list.items()) {
        FileEntry e;
        e.name = item["name"].str();
        e.path = item["path"].str();
        e.lock = item["lock"].str();
        e.dir = item["dir"].boolean();
        e.lock_mine = item["lock_mine"].boolean();
        e.size = uint64_t(item["size"].num());
        e.change = ParseAction(item["change"].str());
        out.push_back(std::move(e));
    }
    return out;
}

std::vector<Lock> ParseLocks(const json::Value &list) {
    std::vector<Lock> out;
    for (const auto &item : list.items()) {
        Lock l;
        l.path = item["path"].str();
        l.owner = item["owner"].str();
        l.owner_id = item["owner_id"].str();
        l.mine = item["mine"].boolean();
        l.locked_at_ms = uint64_t(item["locked_at_ms"].num());
        out.push_back(std::move(l));
    }
    return out;
}

Transfer ParseTransfer(const json::Value &value) {
    Transfer t;
    if (!value.is_object())
        return t;
    t.up = value["direction"].str() == "up";
    t.bytes_done = uint64_t(value["bytes_done"].num());
    t.bytes_total = uint64_t(value["bytes_total"].num());
    t.rate = value["rate"].num(-1);
    t.elapsed_ms = uint64_t(value["elapsed_ms"].num());
    return t;
}

std::string Bytes(uint64_t bytes) {
    static const char *const units[] = {"B", "KB", "MB", "GB", "TB"};
    double value = double(bytes);
    int unit = 0;
    while (value >= 1024 && unit < 4) {
        value /= 1024;
        ++unit;
    }
    char out[32];
    if (unit == 0)
        std::snprintf(out, sizeof out, "%llu B", (unsigned long long)bytes);
    else
        std::snprintf(out, sizeof out, "%.1f %s", value, units[unit]);
    return out;
}

std::string Duration(uint64_t seconds) {
    char out[32];
    if (seconds < 60)
        std::snprintf(out, sizeof out, "%llus", (unsigned long long)seconds);
    else if (seconds < 3600)
        std::snprintf(out, sizeof out, "%llum %02llus", (unsigned long long)(seconds / 60), (unsigned long long)(seconds % 60));
    else
        std::snprintf(out, sizeof out, "%lluh %02llum", (unsigned long long)(seconds / 3600),
                      (unsigned long long)(seconds / 60 % 60));
    return out;
}

std::string DescribeRunning(const Transfer &t) {
    std::string out = t.up ? "UP " : "DOWN ";
    out += t.rate >= 0 ? Bytes(uint64_t(t.rate)) + "/s" : "...";
    out += "  " + Bytes(t.bytes_done);
    if (t.bytes_total) {
        out += " of " + Bytes(t.bytes_total);
        if (t.rate > 0 && t.bytes_total > t.bytes_done)
            out += "  " + Duration(uint64_t(double(t.bytes_total - t.bytes_done) / t.rate + 0.5)) + " left";
    }
    return out;
}

std::string DescribeFinished(const Transfer &t) {
    std::string out = (t.up ? "pushed " : "fetched ") + Bytes(t.bytes_done) + " in ";
    if (t.elapsed_ms < 10'000) {
        char seconds[16];
        std::snprintf(seconds, sizeof seconds, "%.1fs", t.elapsed_ms / 1000.0);
        out += seconds;
    } else {
        out += Duration((t.elapsed_ms + 500) / 1000);
    }
    if (t.rate >= 0)
        out += ", " + Bytes(uint64_t(t.rate)) + "/s";
    return out;
}

std::string Short(const std::string &signature) {
    return signature.substr(0, 7);
}

std::string Date(uint64_t timestamp_ms) {
    if (!timestamp_ms)
        return {};
    std::time_t seconds = std::time_t(timestamp_ms / 1000);
    std::tm local = {};
#if defined(_WIN32)
    localtime_s(&local, &seconds);
#else
    localtime_r(&seconds, &local);
#endif
    char out[32];
    std::strftime(out, sizeof out, "%Y-%m-%d %H:%M", &local);
    return out;
}

} // namespace model
