#include "service_client.hpp"

#include <chrono>
#include <cstring>

#if defined(_WIN32)
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#include <cerrno>
#include <fcntl.h>
#include <poll.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>
#endif

namespace {
constexpr const char *kClientName = "forge-desktop 0.1.0";
// How long to wait for a service we started before calling it unavailable.
constexpr int kStartWaitMs = 5000;
// How often to retry while unavailable, and to try starting it again.
constexpr int kRetryMs = 2000;
constexpr int kRespawnMs = 15000;
// The longest message taken from the service. A workspace's change list runs to about 190
// bytes a file, so this holds over a million changed files.
constexpr size_t kMaxLine = size_t(256) << 20;

int64_t NowMs() {
    using namespace std::chrono;
    return duration_cast<milliseconds>(steady_clock::now().time_since_epoch()).count();
}
} // namespace

ServiceClient::ServiceClient(platform::ServicePaths paths, std::function<void()> wake)
    : paths_(std::move(paths)), wake_(std::move(wake)) {
#if defined(_WIN32)
    signal_ = CreateEventW(nullptr, FALSE, FALSE, nullptr);
#else
    int fds[2];
    if (pipe(fds) == 0) {
        signal_read_ = fds[0];
        signal_write_ = fds[1];
        fcntl(signal_read_, F_SETFL, O_NONBLOCK);
        fcntl(signal_write_, F_SETFL, O_NONBLOCK);
        fcntl(signal_read_, F_SETFD, FD_CLOEXEC);
        fcntl(signal_write_, F_SETFD, FD_CLOEXEC);
    }
#endif
}

ServiceClient::~ServiceClient() {
    stop_ = true;
    Signal();
    if (thread_.joinable())
        thread_.join();
    Close();
#if defined(_WIN32)
    if (signal_)
        CloseHandle(signal_);
#else
    if (signal_read_ >= 0)
        close(signal_read_);
    if (signal_write_ >= 0)
        close(signal_write_);
#endif
}

void ServiceClient::Start() {
    thread_ = std::thread([this] { Run(); });
}

uint64_t ServiceClient::Call(std::string_view method, std::string params_json) {
    uint64_t id = NextId();
    {
        std::lock_guard<std::mutex> lock(mutex_);
        outgoing_.push_back(RequestLine(id, method, params_json));
    }
    Signal();
    return id;
}

std::vector<ServiceClient::Incoming> ServiceClient::Drain() {
    std::lock_guard<std::mutex> lock(mutex_);
    std::vector<Incoming> out;
    out.swap(incoming_);
    return out;
}

std::string ServiceClient::Detail() const {
    std::lock_guard<std::mutex> lock(mutex_);
    return detail_;
}

std::string ServiceClient::RequestLine(uint64_t id, std::string_view method, const std::string &params) const {
    return "{\"jsonrpc\":\"2.0\",\"id\":" + std::to_string(id) + ",\"method\":" + json::Quote(method) +
           ",\"params\":" + (params.empty() ? std::string("{}") : params) + "}\n";
}

void ServiceClient::Push(Incoming incoming) {
    {
        std::lock_guard<std::mutex> lock(mutex_);
        incoming_.push_back(std::move(incoming));
    }
    if (wake_)
        wake_();
}

void ServiceClient::SetState(State state, std::string detail) {
    {
        std::lock_guard<std::mutex> lock(mutex_);
        detail_ = std::move(detail);
    }
    if (state_.exchange(state) != state && wake_)
        wake_();
}

bool ServiceClient::SleepUnlessStopped(int milliseconds) {
    int64_t until = NowMs() + milliseconds;
    while (!stop_) {
        int64_t left = until - NowMs();
        if (left <= 0)
            return true;
        std::this_thread::sleep_for(std::chrono::milliseconds(left < 50 ? left : 50));
    }
    return false;
}

void ServiceClient::Run() {
    int64_t last_spawn = -kRespawnMs;
#if !defined(_WIN32)
    if (paths_.endpoint.size() >= sizeof(sockaddr_un{}.sun_path)) {
        SetState(State::Unavailable, "socket path over " + std::to_string(sizeof(sockaddr_un{}.sun_path) - 1) +
                                         " bytes: " + paths_.endpoint + " (shorten LORE_FORGE_DESKTOP_DIR)");
        return;
    }
#endif
    while (!stop_) {
        if (restart_requested_.exchange(false))
            last_spawn = -kRespawnMs;
        if (Connect()) {
            SetState(State::Connected);
            Push({Incoming::Kind::Connected, {}, {}});
            closed_because_.clear();
            Serve();
            Close();
            if (stop_)
                break;
            {
                std::lock_guard<std::mutex> lock(mutex_);
                outgoing_.clear();
            }
            std::string why = closed_because_.empty() ? "connection closed" : closed_because_;
            SetState(State::Connecting, why);
            Push({Incoming::Kind::Disconnected, {}, why});
            if (!SleepUnlessStopped(300))
                break;
            continue;
        }
        platform::ReapChildren();
        int64_t now = NowMs();
        if (!auto_start_) {
            SetState(State::Unavailable, "stopped");
            if (!SleepUnlessStopped(kRetryMs / 4))
                break;
            continue;
        }
        if (now - last_spawn >= kRespawnMs) {
            last_spawn = now;
            std::string exe = platform::ServiceExecutable(), error;
            if (platform::SpawnDetached(exe, {"--log-file", paths_.log_file}, error))
                SetState(State::StartingService, "starting " + exe);
            else
                SetState(State::Unavailable, error);
            continue;
        }
        if (state_ == State::StartingService && now - last_spawn < kStartWaitMs) {
            if (!SleepUnlessStopped(150))
                break;
            continue;
        }
        if (state_ != State::Unavailable)
            SetState(State::Unavailable, "no service at " + paths_.endpoint + "; log " + paths_.log_file);
        if (!SleepUnlessStopped(kRetryMs))
            break;
    }
}

#if defined(_WIN32)

bool ServiceClient::Connect() {
    std::wstring name;
    {
        int len = MultiByteToWideChar(CP_UTF8, 0, paths_.endpoint.c_str(), -1, nullptr, 0);
        name.resize(size_t(len > 0 ? len - 1 : 0));
        if (len > 1)
            MultiByteToWideChar(CP_UTF8, 0, paths_.endpoint.c_str(), -1, name.data(), len);
    }
    for (int attempt = 0; attempt < 2; ++attempt) {
        HANDLE pipe = CreateFileW(name.c_str(), GENERIC_READ | GENERIC_WRITE, 0, nullptr, OPEN_EXISTING,
                                  FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION, nullptr);
        if (pipe != INVALID_HANDLE_VALUE) {
            pipe_ = pipe;
            return true;
        }
        if (GetLastError() != ERROR_PIPE_BUSY || !WaitNamedPipeW(name.c_str(), 500))
            return false;
    }
    return false;
}

void ServiceClient::Close() {
    if (pipe_) {
        CloseHandle(static_cast<HANDLE>(pipe_));
        pipe_ = nullptr;
    }
}

void ServiceClient::Signal() {
    if (signal_)
        SetEvent(static_cast<HANDLE>(signal_));
}

bool ServiceClient::WriteAll(const std::string &bytes) {
    HANDLE pipe = static_cast<HANDLE>(pipe_);
    OVERLAPPED overlapped = {};
    overlapped.hEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    bool ok = true;
    size_t offset = 0;
    while (ok && offset < bytes.size()) {
        DWORD written = 0;
        ResetEvent(overlapped.hEvent);
        if (!WriteFile(pipe, bytes.data() + offset, DWORD(bytes.size() - offset), nullptr, &overlapped) &&
            GetLastError() != ERROR_IO_PENDING)
            ok = false;
        else if (!GetOverlappedResult(pipe, &overlapped, &written, TRUE))
            ok = false;
        offset += written;
    }
    CloseHandle(overlapped.hEvent);
    return ok;
}

void ServiceClient::Serve() {
    HANDLE pipe = static_cast<HANDLE>(pipe_);
    uint64_t hello = NextId();
    hello_id_ = hello;
    std::string greeting = RequestLine(hello, "hello",
                                       "{\"protocol\":" + std::to_string(kProtocolVersion) +
                                           ",\"client\":" + json::Quote(kClientName) + "}") +
                           RequestLine(NextId(), "status", "{}");
    if (!WriteAll(greeting))
        return;

    OVERLAPPED read = {};
    read.hEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    char chunk[16384];
    std::string buffer;
    bool reading = false, alive = true;
    while (alive && !stop_) {
        if (!reading) {
            ResetEvent(read.hEvent);
            if (!ReadFile(pipe, chunk, sizeof chunk, nullptr, &read) && GetLastError() != ERROR_IO_PENDING)
                break;
            reading = true;
        }
        HANDLE handles[2] = {read.hEvent, static_cast<HANDLE>(signal_)};
        DWORD which = WaitForMultipleObjects(2, handles, FALSE, INFINITE);
        if (which == WAIT_OBJECT_0) {
            DWORD got = 0;
            reading = false;
            if (!GetOverlappedResult(pipe, &read, &got, FALSE) || got == 0)
                break;
            buffer.append(chunk, got);
            size_t newline;
            while ((newline = buffer.find('\n')) != std::string::npos) {
                json::Value message;
                if (json::Parse(std::string_view(buffer).substr(0, newline), message))
                    Push({Incoming::Kind::Message, std::move(message), {}});
                buffer.erase(0, newline + 1);
            }
            if (buffer.size() > kMaxLine) {
                closed_because_ = "a message from the service was over " + std::to_string(kMaxLine >> 20) + " MiB";
                break;
            }
        } else if (which == WAIT_OBJECT_0 + 1) {
            std::deque<std::string> lines;
            {
                std::lock_guard<std::mutex> lock(mutex_);
                lines.swap(outgoing_);
            }
            for (const auto &line : lines)
                if (!WriteAll(line)) {
                    alive = false;
                    break;
                }
        } else {
            break;
        }
    }
    if (reading) {
        DWORD ignored;
        CancelIoEx(pipe, &read);
        GetOverlappedResult(pipe, &read, &ignored, TRUE);
    }
    CloseHandle(read.hEvent);
}

#else

bool ServiceClient::Connect() {
    sockaddr_un address = {};
    address.sun_family = AF_UNIX;
    if (paths_.endpoint.size() >= sizeof address.sun_path)
        return false;
    std::memcpy(address.sun_path, paths_.endpoint.c_str(), paths_.endpoint.size() + 1);
    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0)
        return false;
    fcntl(fd, F_SETFD, FD_CLOEXEC);
#if defined(SO_NOSIGPIPE)
    int one = 1;
    setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, sizeof one);
#endif
    if (connect(fd, reinterpret_cast<sockaddr *>(&address), sizeof address) != 0) {
        close(fd);
        return false;
    }
    socket_ = fd;
    return true;
}

void ServiceClient::Close() {
    if (socket_ >= 0) {
        close(socket_);
        socket_ = -1;
    }
}

void ServiceClient::Signal() {
    if (signal_write_ >= 0) {
        char byte = 1;
        // A full pipe already means "look at the queue".
        ssize_t ignored = write(signal_write_, &byte, 1);
        (void)ignored;
    }
}

bool ServiceClient::WriteAll(const std::string &bytes) {
    size_t offset = 0;
    while (offset < bytes.size()) {
#if defined(MSG_NOSIGNAL)
        ssize_t sent = send(socket_, bytes.data() + offset, bytes.size() - offset, MSG_NOSIGNAL);
#else
        ssize_t sent = send(socket_, bytes.data() + offset, bytes.size() - offset, 0);
#endif
        if (sent < 0 && errno == EINTR)
            continue;
        if (sent <= 0)
            return false;
        offset += size_t(sent);
    }
    return true;
}

void ServiceClient::Serve() {
    uint64_t hello = NextId();
    hello_id_ = hello;
    std::string greeting = RequestLine(hello, "hello",
                                       "{\"protocol\":" + std::to_string(kProtocolVersion) +
                                           ",\"client\":" + json::Quote(kClientName) + "}") +
                           RequestLine(NextId(), "status", "{}");
    if (!WriteAll(greeting))
        return;

    std::string buffer;
    char chunk[16384];
    while (!stop_) {
        pollfd fds[2] = {{socket_, POLLIN, 0}, {signal_read_, POLLIN, 0}};
        int ready = poll(fds, 2, -1);
        if (ready < 0) {
            if (errno == EINTR)
                continue;
            return;
        }
        if (fds[1].revents & POLLIN) {
            char drain[64];
            while (read(signal_read_, drain, sizeof drain) > 0) {
            }
            std::deque<std::string> lines;
            {
                std::lock_guard<std::mutex> lock(mutex_);
                lines.swap(outgoing_);
            }
            for (const auto &line : lines)
                if (!WriteAll(line))
                    return;
        }
        if (fds[0].revents & (POLLIN | POLLHUP | POLLERR)) {
            ssize_t got = recv(socket_, chunk, sizeof chunk, 0);
            if (got < 0 && errno == EINTR)
                continue;
            if (got <= 0)
                return;
            buffer.append(chunk, size_t(got));
            size_t newline;
            while ((newline = buffer.find('\n')) != std::string::npos) {
                json::Value message;
                if (json::Parse(std::string_view(buffer).substr(0, newline), message))
                    Push({Incoming::Kind::Message, std::move(message), {}});
                buffer.erase(0, newline + 1);
            }
            if (buffer.size() > kMaxLine) {
                closed_because_ = "a message from the service was over " + std::to_string(kMaxLine >> 20) + " MiB";
                return;
            }
        }
    }
}

#endif
