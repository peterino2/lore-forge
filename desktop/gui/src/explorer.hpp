// The repository explorer: files, the revision graph, a branch tree and local changes, for
// the workspace selected in the sidebar. It draws what model::Repo holds and asks its host
// for anything missing; the host fetches it from the service.
#pragma once
#include "model.hpp"

#include <set>
#include <string>
#include <vector>

// What the explorer asks of the app. Load* calls mark the item loading before they return.
class ExplorerHost {
  public:
    virtual ~ExplorerHost() = default;
    virtual void LoadHistory() = 0;
    virtual void LoadDir(const std::string &dir) = 0;
    virtual void LoadRevision(const std::string &signature) = 0;
    virtual void LoadFileHistory(const std::string &path) = 0;
    virtual void LoadChanges() = 0;
    virtual void LoadLocks() = 0;
    virtual void Refresh() = 0;
    virtual void Sync() = 0;
    virtual void Submit(const std::string &message, const std::vector<std::string> &paths, bool keep_locks) = 0;
    virtual void SignIn() = 0;
    virtual void Lock(const std::vector<std::string> &paths) = 0;
    // `force` releases other people's locks too, which the server allows repository admins.
    virtual void Unlock(const std::vector<std::string> &paths, bool force) = 0;
    // autosync: "off", "interval" or "on_change".
    virtual void SetAutosync(const std::string &autosync, uint64_t interval_s) = 0;
    virtual void SetLockOnEdit(bool on) = 0;
};

class Explorer {
  public:
    // "files", "graph", "tree", "changes" or "locks".
    void SetTab(const std::string &name);
    // The sidebar's branch list for `repo`.
    void DrawBranches(const model::Repo &repo);
    // The main area. `connected` is whether the service is there to ask.
    void Draw(const model::Workspace &workspace, model::Repo &repo, ExplorerHost &host, bool connected);
    // After a submit finishes, so the message box starts empty.
    void ClearMessage() { message_[0] = 0; }

  private:
    enum class Tab { Files, Graph, Tree, Changes, Locks };

    // One row of the revision graph: which lanes carry lines in and out, where the node sits.
    struct GraphRow {
        std::vector<std::string> before, after; // the revision each lane waits for
        int node = 0;
        std::vector<int> incoming;                 // lanes that end in this node
        std::vector<std::pair<int, bool>> parents; // lane of each parent; true for the first
    };

    void Layout(const model::Repo &repo);
    void DrawBar(const model::Workspace &ws, const model::Repo &repo, ExplorerHost &host, bool connected);
    void DrawFiles(const model::Workspace &ws, model::Repo &repo, ExplorerHost &host);
    void DrawBreadcrumbs(const model::Workspace &ws);
    void DrawDirTree(model::Repo &repo, ExplorerHost &host, const std::string &dir, const std::string &name, int depth);
    void DrawFileList(model::Repo &repo, ExplorerHost &host);
    void DrawFileDetails(const model::Workspace &ws, model::Repo &repo, ExplorerHost &host);
    void DrawGraph(model::Repo &repo, ExplorerHost &host);
    void DrawRevisionDetails(model::Repo &repo, ExplorerHost &host);
    void DrawTree(model::Repo &repo, ExplorerHost &host);
    void DrawChanges(const model::Workspace &ws, model::Repo &repo, ExplorerHost &host, bool connected);
    void DrawLocks(const model::Workspace &ws, model::Repo &repo, ExplorerHost &host, bool connected);
    void DrawAutosync(const model::Workspace &ws, ExplorerHost &host, bool connected);
    void DrawRevisionLine(const model::Repo &repo, const model::Revision &rev, float x, float y, float right);
    void DrawChangeRow(const model::Change &change, float indent);
    void GoToFile(const std::string &path);
    void SelectRevision(const std::string &signature);
    ImU32 BranchColour(const model::Repo &repo, const std::string &branch_id) const;

    std::string workspace_; // the workspace the state below belongs to
    std::vector<GraphRow> graph_;
    size_t graph_key_ = 0; // which revision list graph_ was laid out for
    int lanes_ = 1;

    Tab tab_ = Tab::Files;
    std::string dir_;           // the directory the file list shows; "" is the root
    std::string selected_path_; // the file or directory selected in the list
    std::string selected_rev_;
    bool scroll_to_rev_ = false;
    std::set<std::string> open_dirs_, open_branches_, open_revisions_;
    std::set<std::string> marked_;      // files chosen in the file list, for LOCK and UNLOCK
    std::set<std::string> lock_marked_; // rows chosen in the LOCKS tab
    bool keep_locks_ = false;
    int interval_min_ = 5; // the autosync popup's minutes while it is open
    char message_[2048] = {};
};
