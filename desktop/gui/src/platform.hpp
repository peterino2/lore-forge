// Platform details the GUI needs outside UHDK: where the service listens, and starting it.
// The locations mirror `forge_protocol::Paths` in desktop/protocol/src/lib.rs; change both.
#pragma once
#include <string>
#include <vector>

namespace platform {

struct ServicePaths {
    // Unix: the socket's path. Windows: the named pipe's name, as UTF-8.
    std::string endpoint;
    std::string config_dir;
    std::string log_file;
    std::string config_file;
};

// False with `error` set when the environment gives no home directory.
bool GetServicePaths(ServicePaths &out, std::string &error);

// The directory holding this executable, without a trailing separator.
std::string ExecutableDir();

// The service executable to start: the override if set, else $FORGE_SERVICE_BIN, else
// forge-service beside this executable.
std::string ServiceExecutable();
void SetServiceExecutable(std::string path);

// Creates a fresh private directory under the system's temporary directory.
bool MakeTempDir(std::string &out, std::string &error);

// Sets an environment variable for this process and the processes it starts.
void SetEnv(const char *name, const std::string &value);

// Starts `exe` with `args` in its own session, detached from this process's terminal and
// lifetime, with no standard streams. Reaps it if it exits while we run.
bool SpawnDetached(const std::string &exe, const std::vector<std::string> &args, std::string &error);

// Collects exit statuses of detached children that have ended, so none linger as zombies.
void ReapChildren();

// 64-bit FNV-1a, matching `forge_protocol::fnv1a`.
unsigned long long Fnv1a(const std::string &bytes);

} // namespace platform
