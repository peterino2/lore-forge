// What the GUI knows about the service's workspaces and their repositories, parsed from the
// protocol's JSON (desktop/protocol/src/lib.rs is the reference for every field).
#pragma once
#include "imgui.h"
#include "json.hpp"

#include <cstdint>
#include <map>
#include <set>
#include <string>
#include <vector>

namespace model {

enum class Action { None, Add, Modify, Delete, Move, Copy };
Action ParseAction(const std::string &text);

struct Activity {
    std::string kind, phase; // phase: started, running, finished, failed; empty when none
    std::string message;
    float progress = -1;
};

struct Workspace {
    std::string id, name, path, remote, state, autosync;
    std::string branch, signature, error;
    uint64_t revision = 0, changes = 0;
    bool ahead = false, behind = false, online = false, signed_in = false;
    Activity activity;
};

struct Change {
    std::string path, from;
    Action action = Action::Modify;
    bool staged = false, conflict = false;
};

struct Branch {
    std::string id, name, head;
    bool current = false, remote_only = false;
    ImU32 colour = 0;
};

struct Revision {
    std::string signature, branch, message, author;
    std::vector<std::string> parents; // first parent first
    uint64_t number = 0, timestamp_ms = 0;
};

struct FileEntry {
    std::string name, path, lock;
    bool dir = false, lock_mine = false;
    uint64_t size = 0;
    Action change = Action::None;
};

// Something read from the service: absent, on its way, there, or failed.
enum class Load { None, Loading, Ready, Failed };

// One workspace's repository as the explorer has read it so far. Reset when the workspace
// moves (a new revision or different local changes); revisions' changes never change and stay.
struct Repo {
    // Bumped by Reset, so answers to requests made before it are dropped.
    unsigned generation = 0;
    Load history = Load::None;
    std::string history_error;
    std::vector<Branch> branches;
    std::vector<Revision> revisions; // newest first; children before parents

    std::map<std::string, std::vector<FileEntry>> dirs; // by directory; "" is the root
    std::map<std::string, Load> dir_state;
    std::map<std::string, std::string> dir_errors;

    std::map<std::string, std::vector<Change>> revision_changes; // by signature
    std::set<std::string> revisions_loading;

    std::map<std::string, std::vector<Revision>> file_history; // by path
    std::set<std::string> file_history_loading;

    Load changes_state = Load::None;
    std::vector<Change> changes;
    std::set<std::string> unchecked; // changes left out of the next submit

    void Reset(); // everything but revision_changes
    const Revision *FindRevision(const std::string &signature) const;
    const Branch *FindBranch(const std::string &id) const;
    const Branch *CurrentBranch() const;
    const FileEntry *FindEntry(const std::string &path) const;
};

std::vector<Workspace> ParseWorkspaces(const json::Value &list, const std::vector<Workspace> &previous);
std::vector<Change> ParseChanges(const json::Value &list);
std::vector<Branch> ParseBranches(const json::Value &list);
std::vector<Revision> ParseRevisions(const json::Value &list);
std::vector<FileEntry> ParseEntries(const json::Value &list);

// "a3f9c21": the first seven hex digits of a signature.
std::string Short(const std::string &signature);
// "2026-11-25 14:03" in local time; empty for 0.
std::string Date(uint64_t timestamp_ms);

} // namespace model
