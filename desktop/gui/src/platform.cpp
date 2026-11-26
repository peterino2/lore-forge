#include "platform.hpp"

#include <cstdio>
#include <cstdlib>

#if defined(_WIN32)
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#include <climits>
#include <cstdlib>
#include <fcntl.h>
#include <spawn.h>
#include <sys/wait.h>
#include <unistd.h>
#if defined(__APPLE__)
#include <mach-o/dyld.h>
#endif
extern char **environ;
#endif

namespace platform {

static std::string g_service_override;

void SetServiceExecutable(std::string path) {
    g_service_override = std::move(path);
}

unsigned long long Fnv1a(const std::string &bytes) {
    unsigned long long hash = 0xcbf29ce484222325ull;
    for (unsigned char byte : bytes) {
        hash ^= byte;
        hash *= 0x100000001b3ull;
    }
    return hash;
}

#if defined(_WIN32)

static std::string ToUtf8(const wchar_t *text) {
    if (!text || !*text)
        return {};
    int len = WideCharToMultiByte(CP_UTF8, 0, text, -1, nullptr, 0, nullptr, nullptr);
    std::string out(size_t(len > 0 ? len - 1 : 0), '\0');
    if (len > 1)
        WideCharToMultiByte(CP_UTF8, 0, text, -1, out.data(), len, nullptr, nullptr);
    return out;
}

static std::wstring ToWide(const std::string &text) {
    if (text.empty())
        return {};
    int len = MultiByteToWideChar(CP_UTF8, 0, text.c_str(), -1, nullptr, 0);
    std::wstring out(size_t(len > 0 ? len - 1 : 0), L'\0');
    if (len > 1)
        MultiByteToWideChar(CP_UTF8, 0, text.c_str(), -1, out.data(), len);
    return out;
}

static std::string Env(const wchar_t *name) {
    return ToUtf8(_wgetenv(name));
}

bool GetServicePaths(ServicePaths &out, std::string &error) {
    std::string override_dir = Env(L"LORE_FORGE_DESKTOP_DIR");
    std::string dir = override_dir;
    if (dir.empty()) {
        std::string appdata = Env(L"APPDATA");
        if (appdata.empty()) {
            error = "APPDATA is not set";
            return false;
        }
        dir = appdata + "\\lore-forge";
    }
    std::string user = Env(L"USERNAME");
    if (user.empty())
        user = "user";
    for (char &c : user)
        if (!((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '-' || c == '_'))
            c = '_';
    out.endpoint = "\\\\.\\pipe\\lore-forge-service-" + user;
    if (!override_dir.empty()) {
        char hash[24];
        std::snprintf(hash, sizeof hash, "-%016llx", Fnv1a(override_dir));
        out.endpoint += hash;
    }
    out.config_dir = dir;
    out.log_file = dir + "\\service.log";
    out.config_file = dir + "\\desktop.toml";
    return true;
}

std::string ExecutableDir() {
    std::wstring path(MAX_PATH, L'\0');
    for (;;) {
        DWORD len = GetModuleFileNameW(nullptr, path.data(), DWORD(path.size()));
        if (len == 0)
            return ".";
        if (len < path.size()) {
            path.resize(len);
            break;
        }
        path.resize(path.size() * 2);
    }
    size_t slash = path.find_last_of(L"\\/");
    return ToUtf8(slash == std::wstring::npos ? L"." : path.substr(0, slash).c_str());
}

std::string ServiceExecutable() {
    if (!g_service_override.empty())
        return g_service_override;
    std::string bin = Env(L"FORGE_SERVICE_BIN");
    return bin.empty() ? ExecutableDir() + "\\forge-service.exe" : bin;
}

bool MakeTempDir(std::string &out, std::string &error) {
    wchar_t base[MAX_PATH + 1];
    DWORD len = GetTempPathW(MAX_PATH + 1, base);
    if (len == 0 || len > MAX_PATH) {
        error = "no temporary directory";
        return false;
    }
    for (int attempt = 0; attempt < 16; ++attempt) {
        std::wstring dir = std::wstring(base) + L"forge-desktop-" + std::to_wstring(GetCurrentProcessId()) + L"-" +
                           std::to_wstring(GetTickCount64() + attempt);
        if (CreateDirectoryW(dir.c_str(), nullptr)) {
            out = ToUtf8(dir.c_str());
            return true;
        }
    }
    error = "cannot create a temporary directory";
    return false;
}

void SetEnv(const char *name, const std::string &value) {
    _wputenv_s(ToWide(name).c_str(), ToWide(value).c_str());
}

static std::wstring QuoteArg(const std::wstring &arg) {
    // CommandLineToArgvW rules: backslashes double only before a quote.
    std::wstring out = L"\"";
    size_t slashes = 0;
    for (wchar_t c : arg) {
        if (c == L'\\') {
            ++slashes;
        } else if (c == L'"') {
            out.append(slashes * 2 + 1, L'\\');
            out += c;
            slashes = 0;
        } else {
            out.append(slashes, L'\\');
            out += c;
            slashes = 0;
        }
    }
    out.append(slashes * 2, L'\\');
    out += L'"';
    return out;
}

bool SpawnDetached(const std::string &exe, const std::vector<std::string> &args, std::string &error) {
    std::wstring wexe = ToWide(exe);
    std::wstring command = QuoteArg(wexe);
    for (const auto &arg : args)
        command += L" " + QuoteArg(ToWide(arg));
    STARTUPINFOW startup = {};
    startup.cb = sizeof startup;
    PROCESS_INFORMATION process = {};
    if (!CreateProcessW(wexe.c_str(), command.data(), nullptr, nullptr, FALSE,
                        DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP, nullptr, nullptr, &startup, &process)) {
        error = "cannot start " + exe + " (error " + std::to_string(GetLastError()) + ")";
        return false;
    }
    CloseHandle(process.hThread);
    CloseHandle(process.hProcess);
    return true;
}

void ReapChildren() {}

#else

static std::string Env(const char *name) {
    const char *value = std::getenv(name);
    return value ? value : "";
}

bool GetServicePaths(ServicePaths &out, std::string &error) {
    std::string config, runtime;
    std::string override_dir = Env("LORE_FORGE_DESKTOP_DIR");
    if (!override_dir.empty()) {
        config = runtime = override_dir;
    } else {
        std::string home = Env("HOME");
        if (home.empty()) {
            error = "HOME is not set";
            return false;
        }
#if defined(__APPLE__)
        config = runtime = home + "/Library/Application Support/lore-forge";
#else
        std::string xdg_config = Env("XDG_CONFIG_HOME");
        config = (xdg_config.empty() ? home + "/.config" : xdg_config) + "/lore-forge";
        std::string xdg_runtime = Env("XDG_RUNTIME_DIR");
        runtime = xdg_runtime.empty() ? home + "/.local/state/lore-forge" : xdg_runtime + "/lore-forge";
#endif
    }
    out.endpoint = runtime + "/service.sock";
    out.config_dir = config;
    out.log_file = config + "/service.log";
    out.config_file = config + "/desktop.toml";
    return true;
}

std::string ExecutableDir() {
    std::string path;
#if defined(__APPLE__)
    uint32_t size = 0;
    _NSGetExecutablePath(nullptr, &size);
    std::string raw(size, '\0');
    if (_NSGetExecutablePath(raw.data(), &size) != 0)
        return ".";
    char resolved[PATH_MAX];
    path = realpath(raw.c_str(), resolved) ? resolved : raw.c_str();
#else
    char buffer[PATH_MAX];
    ssize_t len = readlink("/proc/self/exe", buffer, sizeof buffer - 1);
    if (len <= 0)
        return ".";
    path.assign(buffer, size_t(len));
#endif
    size_t slash = path.find_last_of('/');
    return slash == std::string::npos ? "." : path.substr(0, slash);
}

std::string ServiceExecutable() {
    if (!g_service_override.empty())
        return g_service_override;
    std::string bin = Env("FORGE_SERVICE_BIN");
    return bin.empty() ? ExecutableDir() + "/forge-service" : bin;
}

bool MakeTempDir(std::string &out, std::string &error) {
    std::string base = Env("TMPDIR");
    if (base.empty())
        base = "/tmp";
    if (base.back() != '/')
        base += '/';
    std::string pattern = base + "forge-desktop-XXXXXX";
    std::vector<char> buffer(pattern.begin(), pattern.end());
    buffer.push_back('\0');
    if (!mkdtemp(buffer.data())) {
        error = "cannot create a temporary directory under " + base;
        return false;
    }
    out = buffer.data();
    return true;
}

void SetEnv(const char *name, const std::string &value) {
    setenv(name, value.c_str(), 1);
}

bool SpawnDetached(const std::string &exe, const std::vector<std::string> &args, std::string &error) {
    std::vector<char *> argv;
    argv.push_back(const_cast<char *>(exe.c_str()));
    for (const auto &arg : args)
        argv.push_back(const_cast<char *>(arg.c_str()));
    argv.push_back(nullptr);

    posix_spawn_file_actions_t actions;
    posix_spawn_file_actions_init(&actions);
    for (int fd = 0; fd <= 2; ++fd)
        posix_spawn_file_actions_addopen(&actions, fd, "/dev/null", fd == 0 ? O_RDONLY : O_WRONLY, 0);
    posix_spawnattr_t attr;
    posix_spawnattr_init(&attr);
#if defined(POSIX_SPAWN_SETSID)
    // Its own session: no controlling terminal, untouched by the GUI's Ctrl-C.
    posix_spawnattr_setflags(&attr, POSIX_SPAWN_SETSID);
#endif
    pid_t pid = 0;
    int result = posix_spawn(&pid, exe.c_str(), &actions, &attr, argv.data(), environ);
    posix_spawn_file_actions_destroy(&actions);
    posix_spawnattr_destroy(&attr);
    if (result != 0) {
        error = "cannot start " + exe + ": " + std::to_string(result);
        return false;
    }
    return true;
}

void ReapChildren() {
    int status;
    while (waitpid(-1, &status, WNOHANG) > 0) {
    }
}

#endif

} // namespace platform
