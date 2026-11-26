#ifndef _WIN32
#define _GNU_SOURCE
#define _DARWIN_C_SOURCE
#endif
#include "native.h"

#include <limits.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include "windows/nocrt.h"

typedef struct z_file_reader {
    HANDLE handle;
} z_file_reader;

typedef struct z_file_writer {
    HANDLE handle;
    WCHAR *target;
    WCHAR *temporary;
} z_file_writer;

static volatile LONG temporary_id;

static WCHAR *append_decimal(WCHAR *out, uint64_t value) {
    WCHAR digits[20];
    unsigned count = 0;
    do {
        digits[count++] = (WCHAR)(L'0' + value % 10);
        value /= 10;
    } while (value);
    while (count)
        *out++ = digits[--count];
    return out;
}

/* Writes "<target>.uhdk-<pid>-<id>"; out holds target_len + 48 characters. */
static void temporary_path(WCHAR *out, const WCHAR *target, size_t target_len, DWORD pid, LONG id) {
    memcpy(out, target, target_len * sizeof(*out));
    out += target_len;
    for (const WCHAR *s = L".uhdk-"; *s; s++)
        *out++ = *s;
    out = append_decimal(out, pid);
    *out++ = L'-';
    if (id < 0)
        *out++ = L'-';
    out = append_decimal(out, id < 0 ? (uint64_t)(-(int64_t)id) : (uint64_t)id);
    *out = 0;
}

static WCHAR *wide_path(uhdk_bytes path) {
    if (path.len > INT_MAX || (path.len != 0 && !path.ptr))
        return NULL;
    int count = MultiByteToWideChar(
        CP_UTF8, MB_ERR_INVALID_CHARS, (const char *)path.ptr, (int)path.len, NULL, 0
    );
    if (count <= 0)
        return NULL;
    WCHAR *result = z_malloc(((size_t)count + 1) * sizeof(*result));
    if (!result) {
        SetLastError(ERROR_NOT_ENOUGH_MEMORY);
        return NULL;
    }
    if (MultiByteToWideChar(
            CP_UTF8, MB_ERR_INVALID_CHARS, (const char *)path.ptr, (int)path.len, result, count
        ) != count) {
        z_free(result);
        return NULL;
    }
    result[count] = 0;
    return result;
}

static uint32_t windows_error(DWORD error) {
    switch (error) {
    case ERROR_FILE_NOT_FOUND:
    case ERROR_PATH_NOT_FOUND:
    case ERROR_INVALID_NAME:
        return Z_FILE_NOT_FOUND;
    case ERROR_NO_UNICODE_TRANSLATION:
        return Z_FILE_INVALID_PATH;
    case ERROR_ACCESS_DENIED:
    case ERROR_SHARING_VIOLATION:
    case ERROR_WRITE_PROTECT:
        return Z_FILE_ACCESS_DENIED;
    case ERROR_NOT_ENOUGH_MEMORY:
    case ERROR_OUTOFMEMORY:
        return Z_FILE_OUT_OF_MEMORY;
    default:
        return Z_FILE_OS_ERROR;
    }
}

static int metadata_from_handle(HANDLE handle, z_file_metadata *out) {
    BY_HANDLE_FILE_INFORMATION info;
    if (!GetFileInformationByHandle(handle, &info))
        return 0;
    ULARGE_INTEGER size = {.LowPart = info.nFileSizeLow, .HighPart = info.nFileSizeHigh};
    ULARGE_INTEGER modified = {
        .LowPart = info.ftLastWriteTime.dwLowDateTime,
        .HighPart = info.ftLastWriteTime.dwHighDateTime
    };
    const uint64_t epoch_100ns = UINT64_C(116444736000000000);
    out->size = size.QuadPart;
    out->modified_ns =
        modified.QuadPart >= epoch_100ns ? (int64_t)((modified.QuadPart - epoch_100ns) * 100) : 0;
    out->type = (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) ? Z_FILE_TYPE_DIRECTORY
                                                                   : Z_FILE_TYPE_REGULAR;
    return 1;
}

int64_t z_io_now(uint32_t clock) {
    if (clock == 3 || clock == 4) {
        FILETIME created, exited, kernel, user;
        BOOL ok = clock == 3
                      ? GetProcessTimes(GetCurrentProcess(), &created, &exited, &kernel, &user)
                      : GetThreadTimes(GetCurrentThread(), &created, &exited, &kernel, &user);
        if (!ok)
            return 0;
        ULARGE_INTEGER k = {.LowPart = kernel.dwLowDateTime, .HighPart = kernel.dwHighDateTime};
        ULARGE_INTEGER u = {.LowPart = user.dwLowDateTime, .HighPart = user.dwHighDateTime};
        return (int64_t)((k.QuadPart + u.QuadPart) * 100);
    }
    if (clock == 0) {
        FILETIME value;
        GetSystemTimePreciseAsFileTime(&value);
        ULARGE_INTEGER ticks = {.LowPart = value.dwLowDateTime, .HighPart = value.dwHighDateTime};
        return (int64_t)((ticks.QuadPart - UINT64_C(116444736000000000)) * 100);
    }
    LARGE_INTEGER frequency, counter;
    if (!QueryPerformanceFrequency(&frequency) || !QueryPerformanceCounter(&counter))
        return 0;
    uint64_t seconds = (uint64_t)counter.QuadPart / (uint64_t)frequency.QuadPart;
    uint64_t remainder = (uint64_t)counter.QuadPart % (uint64_t)frequency.QuadPart;
    return (int64_t)(seconds * UINT64_C(1000000000) +
                     remainder * UINT64_C(1000000000) / (uint64_t)frequency.QuadPart);
}

void z_io_wait(const uint32_t *address, uint32_t expected, uint64_t timeout_ns, uhdk_bool timed) {
    DWORD timeout = INFINITE;
    if (timed) {
        uint64_t milliseconds = (timeout_ns + UINT64_C(999999)) / UINT64_C(1000000);
        timeout = milliseconds >= INFINITE ? INFINITE - 1 : (DWORD)milliseconds;
    }
    (void)WaitOnAddress((volatile VOID *)address, &expected, sizeof(expected), timeout);
}

void z_io_wake(const uint32_t *address, uint32_t max_waiters) {
    if (max_waiters == 1)
        WakeByAddressSingle((PVOID)address);
    else
        WakeByAddressAll((PVOID)address);
}

uint32_t z_file_metadata_read(uhdk_bytes path, uhdk_bool follow, z_file_metadata *out) {
    WCHAR *wide = wide_path(path);
    if (!wide)
        return windows_error(GetLastError());
    DWORD flags = FILE_FLAG_BACKUP_SEMANTICS;
    if (!follow)
        flags |= FILE_FLAG_OPEN_REPARSE_POINT;
    HANDLE handle = CreateFileW(
        wide,
        FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        NULL,
        OPEN_EXISTING,
        flags,
        NULL
    );
    z_free(wide);
    if (handle == INVALID_HANDLE_VALUE)
        return windows_error(GetLastError());
    BY_HANDLE_FILE_INFORMATION raw;
    uint32_t status = Z_FILE_OK;
    if (!GetFileInformationByHandle(handle, &raw))
        status = windows_error(GetLastError());
    else if (!follow && (raw.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT))
        status = Z_FILE_NOT_REGULAR;
    else if (!metadata_from_handle(handle, out))
        status = windows_error(GetLastError());
    CloseHandle(handle);
    return status;
}

uint32_t z_file_reader_open(uhdk_bytes path, void **out) {
    *out = NULL;
    WCHAR *wide = wide_path(path);
    if (!wide)
        return windows_error(GetLastError());
    HANDLE handle = CreateFileW(
        wide,
        GENERIC_READ,
        FILE_SHARE_READ,
        NULL,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
        NULL
    );
    z_free(wide);
    if (handle == INVALID_HANDLE_VALUE)
        return windows_error(GetLastError());
    BY_HANDLE_FILE_INFORMATION info;
    if (!GetFileInformationByHandle(handle, &info)) {
        uint32_t status = windows_error(GetLastError());
        CloseHandle(handle);
        return status;
    }
    if ((info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)) != 0) {
        CloseHandle(handle);
        return Z_FILE_NOT_REGULAR;
    }
    z_file_reader *reader = z_malloc(sizeof(*reader));
    if (!reader) {
        CloseHandle(handle);
        return Z_FILE_OUT_OF_MEMORY;
    }
    reader->handle = handle;
    *out = reader;
    return Z_FILE_OK;
}

uint32_t z_file_reader_read(
    void *opaque,
    uint64_t offset,
    void *buffer,
    size_t capacity,
    size_t *out
) {
    z_file_reader *reader = opaque;
    LARGE_INTEGER position;
    position.QuadPart = (LONGLONG)offset;
    if (!SetFilePointerEx(reader->handle, position, NULL, FILE_BEGIN))
        return windows_error(GetLastError());
    DWORD count = 0;
    DWORD amount = capacity > MAXDWORD ? MAXDWORD : (DWORD)capacity;
    if (!ReadFile(reader->handle, buffer, amount, &count, NULL)) {
        DWORD error = GetLastError();
        if (error != ERROR_HANDLE_EOF)
            return windows_error(error);
    }
    *out = count;
    return Z_FILE_OK;
}

void z_file_reader_close(void *opaque) {
    if (!opaque)
        return;
    z_file_reader *reader = opaque;
    CloseHandle(reader->handle);
    z_free(reader);
}

uint32_t z_file_writer_open(uhdk_bytes path, void **out) {
    *out = NULL;
    WCHAR *target = wide_path(path);
    if (!target)
        return windows_error(GetLastError());
    DWORD attributes = GetFileAttributesW(target);
    if (attributes != INVALID_FILE_ATTRIBUTES) {
        if (attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)) {
            z_free(target);
            return Z_FILE_NOT_REGULAR;
        }
        if (attributes & FILE_ATTRIBUTE_READONLY) {
            z_free(target);
            return Z_FILE_ACCESS_DENIED;
        }
    } else if (GetLastError() != ERROR_FILE_NOT_FOUND && GetLastError() != ERROR_PATH_NOT_FOUND) {
        uint32_t status = windows_error(GetLastError());
        z_free(target);
        return status;
    }
    size_t target_len = z_wcslen(target);
    WCHAR *temporary = z_malloc((target_len + 48) * sizeof(*temporary));
    z_file_writer *writer = z_malloc(sizeof(*writer));
    if (!temporary || !writer) {
        z_free(temporary);
        z_free(writer);
        z_free(target);
        return Z_FILE_OUT_OF_MEMORY;
    }
    HANDLE handle = INVALID_HANDLE_VALUE;
    for (unsigned attempt = 0; attempt < 128; ++attempt) {
        LONG id = InterlockedIncrement(&temporary_id);
        temporary_path(temporary, target, target_len, GetCurrentProcessId(), id);
        handle = CreateFileW(
            temporary, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_TEMPORARY, NULL
        );
        if (handle != INVALID_HANDLE_VALUE || GetLastError() != ERROR_FILE_EXISTS)
            break;
    }
    if (handle == INVALID_HANDLE_VALUE) {
        uint32_t status = windows_error(GetLastError());
        z_free(temporary);
        z_free(writer);
        z_free(target);
        return status;
    }
    writer->handle = handle;
    writer->target = target;
    writer->temporary = temporary;
    *out = writer;
    return Z_FILE_OK;
}

uint32_t z_file_writer_write(
    void *opaque,
    uint64_t offset,
    const void *buffer,
    size_t length,
    size_t *out
) {
    z_file_writer *writer = opaque;
    LARGE_INTEGER position;
    position.QuadPart = (LONGLONG)offset;
    if (!SetFilePointerEx(writer->handle, position, NULL, FILE_BEGIN))
        return windows_error(GetLastError());
    DWORD count = 0;
    DWORD amount = length > MAXDWORD ? MAXDWORD : (DWORD)length;
    if (!WriteFile(writer->handle, buffer, amount, &count, NULL))
        return windows_error(GetLastError());
    *out = count;
    return Z_FILE_OK;
}

uint32_t z_file_writer_commit(void *opaque) {
    z_file_writer *writer = opaque;
    if (!FlushFileBuffers(writer->handle))
        return windows_error(GetLastError());
    CloseHandle(writer->handle);
    writer->handle = INVALID_HANDLE_VALUE;
    if (!MoveFileExW(
            writer->temporary, writer->target, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH
        ))
        return windows_error(GetLastError());
    z_free(writer->temporary);
    z_free(writer->target);
    z_free(writer);
    return Z_FILE_OK;
}

void z_file_writer_close(void *opaque) {
    if (!opaque)
        return;
    z_file_writer *writer = opaque;
    if (writer->handle != INVALID_HANDLE_VALUE)
        CloseHandle(writer->handle);
    DeleteFileW(writer->temporary);
    z_free(writer->temporary);
    z_free(writer->target);
    z_free(writer);
}

#else

#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdatomic.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#ifdef __linux__
#include <linux/futex.h>
#include <sys/syscall.h>
#endif

typedef struct z_file_reader {
    int fd;
} z_file_reader;

typedef struct z_file_writer {
    int fd;
    char *target;
    char *temporary;
} z_file_writer;

static _Atomic uint64_t temporary_id;

#ifdef __APPLE__
#define WAIT_BUCKETS 64
typedef struct wait_bucket {
    pthread_mutex_t mutex;
    pthread_cond_t condition;
} wait_bucket;
static wait_bucket wait_buckets[WAIT_BUCKETS];
static pthread_once_t wait_once = PTHREAD_ONCE_INIT;
static void initialize_wait_buckets(void) {
    for (size_t i = 0; i < WAIT_BUCKETS; ++i) {
        pthread_mutex_init(&wait_buckets[i].mutex, NULL);
        pthread_cond_init(&wait_buckets[i].condition, NULL);
    }
}
static wait_bucket *bucket_for(const uint32_t *address) {
    pthread_once(&wait_once, initialize_wait_buckets);
    return &wait_buckets[((uintptr_t)address >> 2) % WAIT_BUCKETS];
}
#endif

static char *narrow_path(uhdk_bytes path) {
    if ((path.len != 0 && !path.ptr) || path.len > SIZE_MAX - 1 ||
        memchr(path.ptr, 0, (size_t)path.len)) {
        errno = EINVAL;
        return NULL;
    }
    char *result = malloc((size_t)path.len + 1);
    if (!result) {
        errno = ENOMEM;
        return NULL;
    }
    memcpy(result, path.ptr, (size_t)path.len);
    result[path.len] = 0;
    return result;
}

static uint32_t posix_error(int error) {
    switch (error) {
    case ENOENT:
    case ENOTDIR:
        return Z_FILE_NOT_FOUND;
    case EACCES:
    case EPERM:
    case EROFS:
        return Z_FILE_ACCESS_DENIED;
    case ELOOP:
        return Z_FILE_NOT_REGULAR;
    case ENAMETOOLONG:
    case EINVAL:
        return Z_FILE_INVALID_PATH;
    case ENOMEM:
        return Z_FILE_OUT_OF_MEMORY;
    default:
        return Z_FILE_OS_ERROR;
    }
}

static void metadata_from_stat(const struct stat *info, z_file_metadata *out) {
    out->size = info->st_size < 0 ? 0 : (uint64_t)info->st_size;
#ifdef __APPLE__
    out->modified_ns =
        (int64_t)info->st_mtimespec.tv_sec * INT64_C(1000000000) + info->st_mtimespec.tv_nsec;
#else
    out->modified_ns = (int64_t)info->st_mtim.tv_sec * INT64_C(1000000000) + info->st_mtim.tv_nsec;
#endif
    out->type = S_ISREG(info->st_mode)   ? Z_FILE_TYPE_REGULAR
                : S_ISDIR(info->st_mode) ? Z_FILE_TYPE_DIRECTORY
                                         : Z_FILE_TYPE_OTHER;
}

int64_t z_io_now(uint32_t clock) {
    clockid_t id;
    switch (clock) {
    case 0:
        id = CLOCK_REALTIME;
        break;
    case 3:
        id = CLOCK_PROCESS_CPUTIME_ID;
        break;
    case 4:
        id = CLOCK_THREAD_CPUTIME_ID;
        break;
    default:
        id = CLOCK_MONOTONIC;
        break;
    }
    struct timespec value;
    if (clock_gettime(id, &value) != 0)
        return 0;
    return (int64_t)value.tv_sec * INT64_C(1000000000) + value.tv_nsec;
}

void z_io_wait(const uint32_t *address, uint32_t expected, uint64_t timeout_ns, uhdk_bool timed) {
#ifdef __linux__
    struct timespec timeout;
    struct timespec *timeout_ptr = NULL;
    if (timed) {
        timeout.tv_sec = (time_t)(timeout_ns / UINT64_C(1000000000));
        timeout.tv_nsec = (long)(timeout_ns % UINT64_C(1000000000));
        timeout_ptr = &timeout;
    }
    (void)syscall(SYS_futex, address, FUTEX_WAIT_PRIVATE, expected, timeout_ptr, NULL, 0);
#else
    wait_bucket *bucket = bucket_for(address);
    pthread_mutex_lock(&bucket->mutex);
    if (atomic_load_explicit((const _Atomic uint32_t *)address, memory_order_acquire) == expected) {
        if (!timed) {
            (void)pthread_cond_wait(&bucket->condition, &bucket->mutex);
        } else {
            struct timespec deadline;
            clock_gettime(CLOCK_REALTIME, &deadline);
            uint64_t ns = (uint64_t)deadline.tv_nsec + timeout_ns;
            deadline.tv_sec += (time_t)(ns / UINT64_C(1000000000));
            deadline.tv_nsec = (long)(ns % UINT64_C(1000000000));
            (void)pthread_cond_timedwait(&bucket->condition, &bucket->mutex, &deadline);
        }
    }
    pthread_mutex_unlock(&bucket->mutex);
#endif
}

void z_io_wake(const uint32_t *address, uint32_t max_waiters) {
#ifdef __linux__
    int count = max_waiters > INT_MAX ? INT_MAX : (int)max_waiters;
    (void)syscall(SYS_futex, address, FUTEX_WAKE_PRIVATE, count, NULL, NULL, 0);
#else
    wait_bucket *bucket = bucket_for(address);
    pthread_mutex_lock(&bucket->mutex);
    if (max_waiters == 1)
        pthread_cond_signal(&bucket->condition);
    else
        pthread_cond_broadcast(&bucket->condition);
    pthread_mutex_unlock(&bucket->mutex);
#endif
}

uint32_t z_file_metadata_read(uhdk_bytes path, uhdk_bool follow, z_file_metadata *out) {
    char *name = narrow_path(path);
    if (!name)
        return posix_error(errno);
    struct stat info;
    int rc = follow ? stat(name, &info) : lstat(name, &info);
    free(name);
    if (rc != 0)
        return posix_error(errno);
    metadata_from_stat(&info, out);
    return Z_FILE_OK;
}

uint32_t z_file_reader_open(uhdk_bytes path, void **out) {
    *out = NULL;
    char *name = narrow_path(path);
    if (!name)
        return posix_error(errno);
    int fd = open(name, O_RDONLY | O_CLOEXEC | O_NOFOLLOW);
    free(name);
    if (fd < 0)
        return posix_error(errno);
    struct stat info;
    if (fstat(fd, &info) != 0) {
        uint32_t status = posix_error(errno);
        close(fd);
        return status;
    }
    if (!S_ISREG(info.st_mode)) {
        close(fd);
        return Z_FILE_NOT_REGULAR;
    }
    z_file_reader *reader = malloc(sizeof(*reader));
    if (!reader) {
        close(fd);
        return Z_FILE_OUT_OF_MEMORY;
    }
    reader->fd = fd;
    *out = reader;
    return Z_FILE_OK;
}

uint32_t z_file_reader_read(
    void *opaque,
    uint64_t offset,
    void *buffer,
    size_t capacity,
    size_t *out
) {
    z_file_reader *reader = opaque;
    ssize_t count;
    do {
        count = pread(reader->fd, buffer, capacity, (off_t)offset);
    } while (count < 0 && errno == EINTR);
    if (count < 0)
        return posix_error(errno);
    *out = (size_t)count;
    return Z_FILE_OK;
}

void z_file_reader_close(void *opaque) {
    if (!opaque)
        return;
    z_file_reader *reader = opaque;
    close(reader->fd);
    free(reader);
}

uint32_t z_file_writer_open(uhdk_bytes path, void **out) {
    *out = NULL;
    char *target = narrow_path(path);
    if (!target)
        return posix_error(errno);
    struct stat existing;
    mode_t mode = 0600;
    if (lstat(target, &existing) == 0) {
        if (!S_ISREG(existing.st_mode)) {
            free(target);
            return Z_FILE_NOT_REGULAR;
        }
        mode = existing.st_mode & 0777;
    } else if (errno != ENOENT) {
        uint32_t status = posix_error(errno);
        free(target);
        return status;
    }
    size_t target_len = strlen(target);
    char *temporary = malloc(target_len + 64);
    z_file_writer *writer = malloc(sizeof(*writer));
    if (!temporary || !writer) {
        free(temporary);
        free(writer);
        free(target);
        return Z_FILE_OUT_OF_MEMORY;
    }
    int fd = -1;
    for (unsigned attempt = 0; attempt < 128; ++attempt) {
        uint64_t id = atomic_fetch_add_explicit(&temporary_id, 1, memory_order_relaxed) + 1;
        snprintf(
            temporary,
            target_len + 64,
            "%s.uhdk-%ld-%llu",
            target,
            (long)getpid(),
            (unsigned long long)id
        );
        fd = open(temporary, O_CREAT | O_EXCL | O_WRONLY | O_CLOEXEC | O_NOFOLLOW, mode);
        if (fd >= 0 || errno != EEXIST)
            break;
    }
    if (fd < 0) {
        uint32_t status = posix_error(errno);
        free(temporary);
        free(writer);
        free(target);
        return status;
    }
    if (fchmod(fd, mode) != 0) {
        uint32_t status = posix_error(errno);
        close(fd);
        unlink(temporary);
        free(temporary);
        free(writer);
        free(target);
        return status;
    }
    writer->fd = fd;
    writer->target = target;
    writer->temporary = temporary;
    *out = writer;
    return Z_FILE_OK;
}

uint32_t z_file_writer_write(
    void *opaque,
    uint64_t offset,
    const void *buffer,
    size_t length,
    size_t *out
) {
    z_file_writer *writer = opaque;
    ssize_t count;
    do {
        count = pwrite(writer->fd, buffer, length, (off_t)offset);
    } while (count < 0 && errno == EINTR);
    if (count < 0)
        return posix_error(errno);
    *out = (size_t)count;
    return Z_FILE_OK;
}

uint32_t z_file_writer_commit(void *opaque) {
    z_file_writer *writer = opaque;
    if (fsync(writer->fd) != 0)
        return posix_error(errno);
    if (close(writer->fd) != 0) {
        writer->fd = -1;
        return posix_error(errno);
    }
    writer->fd = -1;
    if (rename(writer->temporary, writer->target) != 0)
        return posix_error(errno);
    free(writer->temporary);
    free(writer->target);
    free(writer);
    return Z_FILE_OK;
}

void z_file_writer_close(void *opaque) {
    if (!opaque)
        return;
    z_file_writer *writer = opaque;
    if (writer->fd >= 0)
        close(writer->fd);
    unlink(writer->temporary);
    free(writer->temporary);
    free(writer->target);
    free(writer);
}

#endif
