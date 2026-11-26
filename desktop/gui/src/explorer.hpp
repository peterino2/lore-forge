// The repository explorer: a files tab, the revision graph and a branch tree, over the sample
// repository until the service can report real ones.
#pragma once
#include "sample_repo.hpp"

#include <set>
#include <string>
#include <vector>

// What the explorer shows about the workspace selected in the sidebar.
struct WorkspaceView {
    std::string name;
    bool syncing = false;
    float progress = -1;
    std::string message;
    bool can_sync = false;
};

class Explorer {
  public:
    Explorer();

    // "files", "graph" or "tree".
    void SetTab(const std::string &name);
    // The sidebar's branch list.
    void DrawBranches();
    // The main area. Returns true when the user asked to sync the workspace.
    bool Draw(const WorkspaceView &workspace);

  private:
    enum class Tab { Files, Graph, Tree };

    // One row of the revision graph: which lanes carry lines in and out, where the node sits.
    struct GraphRow {
        std::vector<std::string> before, after; // the revision each lane waits for
        int node = 0;
        std::vector<int> incoming; // lanes that end in this node
        std::vector<std::pair<int, bool>> parents; // lane of each parent; true for the first
    };

    void DrawFiles();
    void DrawBreadcrumbs();
    void DrawDirTree(const sample::Entry &dir, int depth);
    void DrawFileList();
    void DrawFileDetails();
    void DrawGraph();
    void DrawRevisionDetails();
    void DrawTree();
    void DrawRevisionLine(const sample::Revision &rev, float x, float y, float right);
    void DrawChangeRow(const sample::Change &change, float indent);
    void GoToFile(const std::string &path);
    void SelectRevision(const std::string &id);
    ImU32 BranchColour(const std::string &branch) const;

    const sample::Repository &repo_;
    std::vector<GraphRow> graph_;
    int lanes_ = 1;

    Tab tab_ = Tab::Files;
    std::string dir_;           // the directory the file list shows; "" is the root
    std::string selected_path_; // the file or directory selected in the list
    std::string selected_rev_;
    bool scroll_to_rev_ = false;
    std::set<std::string> open_dirs_, open_branches_, open_revisions_;
};
