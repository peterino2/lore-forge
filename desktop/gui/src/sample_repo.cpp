#include "sample_repo.hpp"

#include "theme.hpp"

#include <algorithm>
#include <set>

namespace sample {

namespace {

Entry *Child(Entry &parent, const std::string &name, bool dir) {
    for (auto &c : parent.children)
        if (c.name == name)
            return &c;
    Entry e;
    e.name = name;
    e.path = parent.path.empty() ? name : parent.path + "/" + name;
    e.dir = dir;
    parent.children.push_back(std::move(e));
    return &parent.children.back();
}

void AddFile(Entry &root, const std::string &path, uint64_t size, char local = ' ', std::string lock = {}) {
    Entry *at = &root;
    size_t start = 0;
    for (size_t slash; (slash = path.find('/', start)) != std::string::npos; start = slash + 1)
        at = Child(*at, path.substr(start, slash - start), true);
    Entry *file = Child(*at, path.substr(start), false);
    file->size = size;
    file->local = local;
    file->lock_owner = std::move(lock);
}

void Sort(Entry &e) {
    std::sort(e.children.begin(), e.children.end(), [](const Entry &a, const Entry &b) {
        return a.dir != b.dir ? a.dir : a.name < b.name;
    });
    for (auto &c : e.children)
        Sort(c);
}

Entry *Find(Entry &e, const std::string &path) {
    if (e.path == path)
        return &e;
    for (auto &c : e.children)
        if (path == c.path || (c.dir && path.compare(0, c.path.size() + 1, c.path + "/") == 0))
            return Find(c, path);
    return nullptr;
}

Repository Build() {
    Repository r;
    r.name = "my-game";
    r.current_branch = "main";

    const std::string hero = "Content/Characters/Hero/";
    const std::string game = "Source/Game/";
    r.revisions = {
        {"4be1d07", {"e91c0d2"}, "main", "Tune hero jump height", "bob", "11-25 15:40",
         {{'M', game + "player.cpp"}, {'M', "Config/DefaultGame.ini"}}},
        {"e91c0d2", {"19d3b7a", "7b2a913"}, "main", "Merge fix/net-crash", "alice", "11-25 14:02",
         {{'M', game + "net_session.cpp"}, {'M', game + "net_session.h"}}},
        {"7b2a913", {"0a6e5c4"}, "fix/net-crash", "Guard null session on reconnect", "carol", "11-25 11:18",
         {{'M', game + "net_session.cpp"}, {'M', game + "net_session.h"}}},
        {"c41f8e6", {"8f03ab5"}, "art/hero-v2", "Hero normal map, second pass", "dana", "11-25 10:51",
         {{'M', hero + "hero_normal.png"}}},
        {"19d3b7a", {"d27c9f1"}, "main", "Rebuild lobby lighting", "alice", "11-24 17:30",
         {{'M', "Content/Maps/lobby.umap"}}},
        {"0a6e5c4", {"d27c9f1"}, "fix/net-crash", "Repro for reconnect crash", "carol", "11-24 16:12",
         {{'M', game + "net_session.cpp"}}},
        {"d27c9f1", {"5e8d210", "8f03ab5"}, "main", "Merge art/hero-v2", "alice", "11-24 12:05",
         {{'M', hero + "hero.fbx"}, {'A', hero + "hero_normal.png"}, {'M', hero + "hero_diffuse.png"}}},
        {"8f03ab5", {"3c9e07b"}, "art/hero-v2", "Hero v2 mesh and textures", "dana", "11-23 18:44",
         {{'M', hero + "hero.fbx"}, {'A', hero + "hero_normal.png"}, {'M', hero + "hero_diffuse.png"}}},
        {"5e8d210", {"b6a4f3c"}, "main", "Arena spawn points", "bob", "11-23 15:20",
         {{'M', "Content/Maps/arena.umap"}}},
        {"b6a4f3c", {"f5d1a88"}, "main", "Menu music and hit sounds", "erin", "11-22 13:09",
         {{'A', "Content/Audio/music_menu.ogg"}, {'A', "Content/Audio/sfx_hit.wav"}, {'D', "Content/Audio/placeholder.wav"}}},
        {"3c9e07b", {"f5d1a88"}, "art/hero-v2", "Block out hero v2", "dana", "11-22 11:37",
         {{'M', hero + "hero.fbx"}}},
        {"f5d1a88", {"2a7c6e4"}, "main", "Player movement and networking", "bob", "11-21 16:55",
         {{'A', game + "player.cpp"}, {'A', game + "player.h"}, {'A', game + "net_session.cpp"},
          {'A', game + "net_session.h"}, {'A', "Config/DefaultInput.ini"}}},
        {"2a7c6e4", {}, "main", "Initial import", "alice", "11-20 09:00",
         {{'A', "README.md"}, {'A', "Config/DefaultGame.ini"}, {'A', "Content/Maps/arena.umap"},
          {'A', "Content/Maps/lobby.umap"}, {'A', hero + "hero.fbx"}, {'A', hero + "hero_diffuse.png"},
          {'A', "Content/Audio/placeholder.wav"}}},
    };
    r.branches = {
        {"main", "4be1d07", theme::kForge},
        {"art/hero-v2", "c41f8e6", theme::kGreen},
        {"fix/net-crash", "7b2a913", theme::kBlue},
    };

    r.root.name = r.name;
    r.root.dir = true;
    AddFile(r.root, "README.md", 2'418);
    AddFile(r.root, "Config/DefaultGame.ini", 3'310, 'M');
    AddFile(r.root, "Config/DefaultInput.ini", 7'902);
    AddFile(r.root, "Content/Audio/music_menu.ogg", 4'812'077);
    AddFile(r.root, "Content/Audio/sfx_hit.wav", 211'540);
    AddFile(r.root, hero + "hero.fbx", 48'213'990, ' ', "dana");
    AddFile(r.root, hero + "hero_diffuse.png", 16'777'343);
    AddFile(r.root, hero + "hero_normal.png", 16'780'002);
    AddFile(r.root, "Content/Maps/arena.umap", 92'441'600, ' ', "you");
    AddFile(r.root, "Content/Maps/lobby.umap", 61'004'288);
    AddFile(r.root, game + "net_debug.cpp", 1'204, 'A');
    AddFile(r.root, game + "net_session.cpp", 18'450);
    AddFile(r.root, game + "net_session.h", 2'961);
    AddFile(r.root, game + "player.cpp", 24'118, 'M');
    AddFile(r.root, game + "player.h", 3'377);
    Sort(r.root);

    // Each file's last revision among those reachable from the current branch's head.
    std::set<std::string> reachable;
    std::vector<std::string> pending = {r.FindBranch(r.current_branch)->head};
    while (!pending.empty()) {
        std::string id = pending.back();
        pending.pop_back();
        if (!reachable.insert(id).second)
            continue;
        for (const auto &p : r.FindRevision(id)->parents)
            pending.push_back(p);
    }
    for (const auto &rev : r.revisions) {
        if (!reachable.count(rev.id))
            continue;
        for (const auto &change : rev.changes)
            if (Entry *e = Find(r.root, change.path); e && e->revision.empty())
                e->revision = rev.id;
    }
    return r;
}

} // namespace

const Revision *Repository::FindRevision(const std::string &id) const {
    for (const auto &r : revisions)
        if (r.id == id)
            return &r;
    return nullptr;
}

const Branch *Repository::FindBranch(const std::string &name) const {
    for (const auto &b : branches)
        if (b.name == name)
            return &b;
    return nullptr;
}

const Entry *Repository::FindEntry(const std::string &path) const {
    return Find(const_cast<Entry &>(root), path);
}

const Repository &Get() {
    static const Repository repository = Build();
    return repository;
}

} // namespace sample
