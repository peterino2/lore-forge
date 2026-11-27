// The GUI's connection to forge-service.
//
// A background thread owns the socket (a Unix socket, or a named pipe on Windows): it
// connects, starts the service when nothing answers, sends `hello` then `status`, reads
// messages and writes queued requests. The UI thread only queues requests and drains what
// arrived; `wake` is called whenever there is something to drain. See
// .ai/designs/desktop-client.md for the protocol.
#pragma once
#include "json.hpp"
#include "platform.hpp"

#include <atomic>
#include <cstdint>
#include <deque>
#include <functional>
#include <mutex>
#include <string>
#include <string_view>
#include <thread>
#include <vector>

class ServiceClient {
  public:
    static constexpr int kProtocolVersion = 3;

    enum class State { Connecting, StartingService, Connected, Unavailable };

    struct Incoming {
        enum class Kind { Connected, Disconnected, Message } kind;
        json::Value message;   // Kind::Message: a response or notification
        std::string detail;    // Kind::Disconnected: why
    };

    // `wake` must be safe to call from any thread.
    ServiceClient(platform::ServicePaths paths, std::function<void()> wake);
    ~ServiceClient();
    ServiceClient(const ServiceClient &) = delete;
    ServiceClient &operator=(const ServiceClient &) = delete;

    void Start();

    // Queues a request; returns its id. Dropped if the connection ends before it is sent.
    uint64_t Call(std::string_view method, std::string params_json = "{}");

    std::vector<Incoming> Drain();

    // Whether to start the service when nothing answers. Turn it off before asking the
    // service to shut down, or the client would start it straight back up.
    void SetAutoStart(bool enabled) {
        auto_start_ = enabled;
        if (enabled)
            restart_requested_ = true;
    }
    bool AutoStart() const { return auto_start_.load(); }
    State GetState() const { return state_.load(); }
    std::string Detail() const;
    // Ids of the `hello` and `status` requests sent on the current connection.
    uint64_t HelloId() const { return hello_id_.load(); }

  private:
    void Run();
    bool Connect();
    void Close();
    void Serve();
    bool WriteAll(const std::string &bytes);
    void Push(Incoming incoming);
    void SetState(State state, std::string detail = {});
    void Signal();
    bool SleepUnlessStopped(int milliseconds);
    uint64_t NextId() { return next_id_.fetch_add(1); }
    std::string RequestLine(uint64_t id, std::string_view method, const std::string &params) const;

    platform::ServicePaths paths_;
    std::function<void()> wake_;
    std::thread thread_;
    std::atomic<bool> stop_{false};
    std::atomic<State> state_{State::Connecting};
    std::atomic<uint64_t> next_id_{1};
    std::atomic<uint64_t> hello_id_{0};
    std::atomic<bool> auto_start_{true};
    std::atomic<bool> restart_requested_{false};

    mutable std::mutex mutex_;
    // Set by the reading thread when it gives up on the connection, for the disconnect.
    std::string closed_because_;
    std::string detail_;
    std::deque<std::string> outgoing_;
    std::vector<Incoming> incoming_;

#if defined(_WIN32)
    void *pipe_ = nullptr;   // HANDLE
    void *signal_ = nullptr; // event: outgoing queued or stop
#else
    int socket_ = -1;
    int signal_read_ = -1, signal_write_ = -1; // self-pipe: outgoing queued or stop
#endif
};
