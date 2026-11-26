// Pixel-art look: the Sweetie 16 palette, a bitmap font, square bevelled widgets, hard
// shadows. One art pixel is one logical pixel, so keep positions and sizes whole numbers.
#pragma once
#include "imgui.h"

#include <cstdint>
#include <vector>

namespace theme {

// Sweetie 16, by GrafxKid.
constexpr ImU32 Rgb(uint32_t rgb) {
    return IM_COL32((rgb >> 16) & 0xFF, (rgb >> 8) & 0xFF, rgb & 0xFF, 0xFF);
}
inline constexpr ImU32 kInk = Rgb(0x1a1c2c);     // background, shadows
inline constexpr ImU32 kPanel = Rgb(0x333c57);   // cards
inline constexpr ImU32 kRaised = Rgb(0x566c86);  // buttons
inline constexpr ImU32 kMuted = Rgb(0x94b0c2);   // secondary text, bevel light
inline constexpr ImU32 kPaper = Rgb(0xf4f4f4);   // text
inline constexpr ImU32 kForge = Rgb(0xef7d57);   // accent
inline constexpr ImU32 kSpark = Rgb(0xffcd75);   // accent highlight, warnings
inline constexpr ImU32 kGreen = Rgb(0x38b764);
inline constexpr ImU32 kRed = Rgb(0xb13e53);
inline constexpr ImU32 kBlue = Rgb(0x41a6f6);

ImVec4 Vec(ImU32 colour);

struct Fonts {
    ImFont *font = nullptr;
    float size = 16; // the font's native size; titles use 2x
};

void Apply();
Fonts LoadFonts();

// Widgets drawn in the pixel style.
bool Button(const char *label, bool enabled = true, bool primary = false);
float ButtonWidth(const char *label); // including the shadow
// A tab in a row of tabs; the active one takes the panel colour.
bool Tab(const char *label, bool active);
// A full-width selectable row of `height`. Draw its contents at GetItemRectMin() afterwards.
bool Row(const char *id, bool selected, float height);
void Progress(float fraction, float width);
void Led(ImU32 colour);
void TextColoured(ImU32 colour, const char *text);
// A label in a filled box, one text line high: ink text on `colour`.
float TagWidth(const char *label);
void Tag(const char *label, ImU32 colour);
void TagAt(ImVec2 pos, const char *label, ImU32 colour); // at a screen position, no layout
// Text at a screen position, clipped at `right`, with no layout.
void TextAt(ImVec2 pos, ImU32 colour, const char *text, float right = 1e30f);
// 14x12 pixel glyphs for the file views, drawn at a screen position.
void FolderIcon(ImVec2 pos, bool open);
void FileIcon(ImVec2 pos, ImU32 tint);
// A dotted horizontal rule across the content region.
void Rule();
// A bordered child window that sizes to its contents, with a hard shadow. Pair with EndCard.
void BeginCard(const char *id);
void EndCard();

// RGBA8, top-down, scaled from 16x16 pixel art with no smoothing. `template_image` is black
// on transparent for macOS menu bars, which tint it.
std::vector<uint8_t> TrayIcon(unsigned size, bool template_image);
std::vector<uint8_t> AppIcon(unsigned size);

} // namespace theme
