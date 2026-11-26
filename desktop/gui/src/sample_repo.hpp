// A made-up repository for drafting the explorer UI. It stands in for what the service will
// report once it drives Lore through liblore; the GUI marks it as sample data.
#pragma once
#include "imgui.h"

#include <cstdint>
#include <string>
#include <vector>

namespace sample {

struct Entry {
    std::string name, path; // path is relative to the repository root; "" for the root
    bool dir = false;
    uint64_t size = 0;
    char local = ' ';        // ' ' unchanged, 'M' modified, 'A' added in the working copy
    std::string lock_owner;  // empty when not locked
    std::string revision;    // last revision on the current branch that changed it
    std::vector<Entry> children; // directories first, then by name
};

struct Change {
    char kind; // 'A' added, 'M' modified, 'D' deleted
    std::string path;
};

struct Revision {
    std::string id;
    std::vector<std::string> parents; // first parent first
    std::string branch, message, author, date;
    std::vector<Change> changes;
};

struct Branch {
    std::string name, head;
    ImU32 colour;
};

struct Repository {
    std::string name, current_branch;
    Entry root;
    std::vector<Revision> revisions; // newest first; children before parents
    std::vector<Branch> branches;

    const Revision *FindRevision(const std::string &id) const;
    const Branch *FindBranch(const std::string &name) const;
    const Entry *FindEntry(const std::string &path) const;
};

const Repository &Get();

} // namespace sample
