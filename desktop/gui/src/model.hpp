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

// Bytes moving to or from the server during a sync, submit or clone.
struct Transfer {
    bool up = false;            // to the server (a push); else from it
    uint64_t bytes_done = 0, bytes_total = 0; // total 0: not yet known
    double rate = -1;           // bytes per second; -1 until measured
    uint64_t elapsed_ms = 0;
    bool Any() const { return bytes_done || bytes_total; }
};
Transfer ParseTransfer(const json::Value &value); // none (Any() false) when absent

struct Activity {
    std::string kind, phase; // phase: started, running, finished, failed; empty when none
    std::string message;
    float progress = -1;
    Transfer transfer;        // the running one's
    Transfer last;            // the last finished one, with its average rate
    std::string last_kind;    // what it was: sync, submit or clone
};

struct Workspace {
    std::string id, name, path, remote, state, autosync;
    std::string branch, signature, error;
    std::string warning; // why autosync is holding back
    uint64_t revision = 0, changes = 0, interval_s = 300;
    bool ahead = false, behind = false, online = false, signed_in = false, lock_on_edit = false;
    Activity activity;
};

struct Change {
    std::string path, from;
    std::string lock; // who holds the file's lock; empty when nobody does
    Action action = Action::Modify;
    bool staged = false, conflict = false, lock_mine = false;
    // Locked by someone else: SUBMIT leaves it out.
    bool Blocked() const { return !lock.empty() && !lock_mine; }
};

struct Lock {
    std::string path, owner, owner_id;
    bool mine = false;
    uint64_t locked_at_ms = 0;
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

    Load locks_state = Load::None;
    std::string locks_branch, locks_error;
    std::vector<Lock> locks; // yours first

    void Reset(); // everything but revision_changes
    // After someone locks or unlocks: what shows locks is read again.
    void ResetLocks();
    const Lock *FindLock(const std::string &path) const;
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
std::vector<Lock> ParseLocks(const json::Value &list);

// "a3f9c21": the first seven hex digits of a signature.
std::string Short(const std::string &signature);
// "5.5 GB", "793.0 KB", "17 B": units of 1024, as the file list shows sizes.
std::string Bytes(uint64_t bytes);
// "45s", "3m 20s", "2h 05m".
std::string Duration(uint64_t seconds);
// "UP 40.0 MB/s  2.5 GB of 6.0 GB  1m 30s left" while running.
std::string DescribeRunning(const Transfer &t);
// "pushed 2.5 GB in 2m 20s, 40.0 MB/s" for one that finished; tenths of a second under 10 s.
std::string DescribeFinished(const Transfer &t);

// "2026-11-25 14:03" in local time; empty for 0.
std::string Date(uint64_t timestamp_ms);

} // namespace model
