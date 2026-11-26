// Writes an RGBA8 image as an uncompressed PNG. For --test screenshots; no zlib needed.
#pragma once
#include <cstdint>
#include <string>

namespace png {

// `pixels` is top-down, tightly packed RGBA8. Returns false if the file cannot be written.
bool WriteRgba(const std::string &path, const uint8_t *pixels, uint32_t width, uint32_t height);

} // namespace png
