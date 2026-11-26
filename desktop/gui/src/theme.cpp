#include "theme.hpp"

#include <cmath>
#include <cstring>

extern const unsigned char kVgaFont[];
extern const size_t kVgaFontSize;

namespace theme {

ImVec4 Vec(ImU32 colour) {
    return ImGui::ColorConvertU32ToFloat4(colour);
}

void Apply() {
    ImGuiStyle &style = ImGui::GetStyle();
    style.WindowPadding = {16, 16};
    style.FramePadding = {8, 4};
    style.ItemSpacing = {8, 8};
    style.ItemInnerSpacing = {8, 4};
    style.ScrollbarSize = 8;
    style.WindowRounding = style.ChildRounding = style.FrameRounding = 0;
    style.PopupRounding = style.ScrollbarRounding = style.GrabRounding = style.TabRounding = 0;
    style.WindowBorderSize = 0;
    style.ChildBorderSize = 1;
    style.FrameBorderSize = 1;
    style.PopupBorderSize = 1;
    style.AntiAliasedLines = false;
    style.AntiAliasedLinesUseTex = false;
    style.AntiAliasedFill = false;

    ImVec4 *c = style.Colors;
    c[ImGuiCol_Text] = Vec(kPaper);
    c[ImGuiCol_TextDisabled] = Vec(kMuted);
    c[ImGuiCol_WindowBg] = Vec(kInk);
    c[ImGuiCol_ChildBg] = Vec(kPanel);
    c[ImGuiCol_PopupBg] = Vec(kPanel);
    c[ImGuiCol_Border] = Vec(kRaised);
    c[ImGuiCol_BorderShadow] = {0, 0, 0, 0};
    c[ImGuiCol_FrameBg] = Vec(kInk);
    c[ImGuiCol_FrameBgHovered] = Vec(kPanel);
    c[ImGuiCol_FrameBgActive] = Vec(kPanel);
    c[ImGuiCol_Button] = Vec(kRaised);
    c[ImGuiCol_ButtonHovered] = Vec(kMuted);
    c[ImGuiCol_ButtonActive] = Vec(kForge);
    c[ImGuiCol_Header] = Vec(kRaised);
    c[ImGuiCol_HeaderHovered] = Vec(kMuted);
    c[ImGuiCol_HeaderActive] = Vec(kForge);
    c[ImGuiCol_Separator] = Vec(kRaised);
    c[ImGuiCol_ScrollbarBg] = Vec(kInk);
    c[ImGuiCol_ScrollbarGrab] = Vec(kRaised);
    c[ImGuiCol_ScrollbarGrabHovered] = Vec(kMuted);
    c[ImGuiCol_ScrollbarGrabActive] = Vec(kForge);
    c[ImGuiCol_CheckMark] = Vec(kForge);
    c[ImGuiCol_TextSelectedBg] = Vec(kRaised);
    c[ImGuiCol_NavCursor] = Vec(kSpark);
}

Fonts LoadFonts() {
    Fonts fonts;
    ImFontConfig config;
    config.FontDataOwnedByAtlas = false; // compiled-in data
    config.OversampleH = config.OversampleV = 1;
    config.PixelSnapH = true;
    std::strncpy(config.Name, "IBM VGA 8x16", sizeof config.Name - 1);
    fonts.font = ImGui::GetIO().Fonts->AddFontFromMemoryTTF(const_cast<unsigned char *>(kVgaFont),
                                                           int(kVgaFontSize), fonts.size, &config);
    if (!fonts.font)
        fonts.font = ImGui::GetIO().Fonts->AddFontDefault();
    return fonts;
}

static ImVec2 Floor(ImVec2 v) {
    return {std::floor(v.x), std::floor(v.y)};
}

static void Box(ImDrawList *d, ImVec2 a, ImVec2 b, ImU32 colour) {
    d->AddRectFilled(a, b, colour);
}

// A bevelled block: light top and left edges, dark bottom and right.
static void Bevel(ImDrawList *d, ImVec2 a, ImVec2 b, ImU32 face, ImU32 light, ImU32 dark) {
    Box(d, a, b, face);
    Box(d, a, {b.x, a.y + 1}, light);
    Box(d, a, {a.x + 1, b.y}, light);
    Box(d, {a.x, b.y - 1}, b, dark);
    Box(d, {b.x - 1, a.y}, b, dark);
}

bool Button(const char *label, bool enabled, bool primary) {
    const ImVec2 pad = {10, ImGui::GetStyle().FramePadding.y}; // the face is one frame high
    ImVec2 text = ImGui::CalcTextSize(label, nullptr, true);
    ImVec2 size = {std::floor(text.x + pad.x * 2), std::floor(text.y + pad.y * 2)};
    ImVec2 pos = Floor(ImGui::GetCursorScreenPos());
    ImGui::BeginDisabled(!enabled);
    bool clicked = ImGui::InvisibleButton(label, {size.x + 2, size.y + 2});
    bool held = enabled && ImGui::IsItemActive();
    bool hovered = enabled && ImGui::IsItemHovered();
    ImGui::EndDisabled();

    ImDrawList *d = ImGui::GetWindowDrawList();
    ImVec2 a = held ? ImVec2{pos.x + 2, pos.y + 2} : pos;
    ImVec2 b = {a.x + size.x, a.y + size.y};
    if (!held)
        Box(d, {pos.x + 2, pos.y + 2}, {pos.x + size.x + 2, pos.y + size.y + 2}, kInk);
    ImU32 face = !enabled ? kPanel : primary ? (hovered ? kSpark : kForge) : (hovered ? kMuted : kRaised);
    ImU32 light = !enabled ? kRaised : primary ? kSpark : kMuted;
    ImU32 dark = !enabled ? kInk : primary ? kRed : kPanel;
    Bevel(d, a, b, face, light, dark);
    ImU32 ink = !enabled ? kRaised : primary || hovered ? kInk : kPaper;
    const char *end = std::strstr(label, "##"); // "##" starts an ID suffix, as in ImGui
    d->AddText({a.x + pad.x, a.y + pad.y}, ink, label, end);
    return clicked && enabled;
}

float ButtonWidth(const char *label) {
    return std::floor(ImGui::CalcTextSize(label, nullptr, true).x) + 20 + 2;
}

bool Tab(const char *label, bool active) {
    ImVec2 text = ImGui::CalcTextSize(label, nullptr, true);
    ImVec2 size = {std::floor(text.x) + 24, std::floor(text.y) + 8};
    ImVec2 pos = Floor(ImGui::GetCursorScreenPos());
    bool clicked = ImGui::InvisibleButton(label, size);
    bool hovered = ImGui::IsItemHovered();
    ImDrawList *d = ImGui::GetWindowDrawList();
    ImVec2 b = {pos.x + size.x, pos.y + size.y};
    if (active) {
        Box(d, pos, b, kPanel);
        Box(d, pos, {b.x, pos.y + 2}, kForge);
        Box(d, {pos.x, pos.y + 2}, {pos.x + 1, b.y}, kMuted);
        Box(d, {b.x - 1, pos.y + 2}, b, kInk);
    } else {
        ImVec2 a = {pos.x, pos.y + 3};
        Box(d, a, b, hovered ? kPanel : kInk);
        Box(d, a, {b.x, a.y + 1}, kRaised);
        Box(d, a, {a.x + 1, b.y}, kRaised);
        Box(d, {b.x - 1, a.y}, b, kRaised);
    }
    const char *end = std::strstr(label, "##");
    d->AddText({pos.x + 12, pos.y + (active ? 4 : 5)}, active ? kPaper : hovered ? kPaper : kMuted, label, end);
    return clicked;
}

bool Row(const char *id, bool selected, float height) {
    ImVec2 pos = Floor(ImGui::GetCursorScreenPos());
    float width = std::floor(ImGui::GetContentRegionAvail().x);
    if (width < 1)
        width = 1;
    bool clicked = ImGui::InvisibleButton(id, {width, height});
    bool hovered = ImGui::IsItemHovered();
    ImDrawList *d = ImGui::GetWindowDrawList();
    if (selected) {
        Box(d, pos, {pos.x + width, pos.y + height}, kRaised);
        Box(d, pos, {pos.x + 2, pos.y + height}, kForge);
    } else if (hovered) {
        Box(d, pos, {pos.x + width, pos.y + height}, kPanel);
    }
    return clicked;
}

void Progress(float fraction, float width) {
    const float cell = 6, gap = 2, height = 10;
    int cells = int((width - 4 + gap) / (cell + gap));
    if (cells < 1)
        cells = 1;
    int filled = int(std::lround(fraction * cells));
    ImVec2 pos = Floor(ImGui::GetCursorScreenPos());
    float used = 4 + cells * (cell + gap) - gap;
    ImGui::Dummy({used, height + 4});
    ImDrawList *d = ImGui::GetWindowDrawList();
    Box(d, pos, {pos.x + used, pos.y + height + 4}, kInk);
    for (int i = 0; i < cells; ++i) {
        ImVec2 a = {pos.x + 2 + i * (cell + gap), pos.y + 2};
        Box(d, a, {a.x + cell, a.y + height}, i < filled ? (i == filled - 1 ? kSpark : kForge) : kPanel);
    }
}

void Led(ImU32 colour) {
    const float size = 8;
    float line = ImGui::GetTextLineHeight();
    ImVec2 pos = Floor(ImGui::GetCursorScreenPos());
    pos.y += std::floor((line - size) / 2);
    ImGui::Dummy({size, line});
    ImDrawList *d = ImGui::GetWindowDrawList();
    Box(d, pos, {pos.x + size, pos.y + size}, kInk);
    Box(d, {pos.x + 1, pos.y + 1}, {pos.x + size - 1, pos.y + size - 1}, colour);
    Box(d, {pos.x + 2, pos.y + 2}, {pos.x + 4, pos.y + 4}, kPaper);
}

void TextColoured(ImU32 colour, const char *text) {
    ImGui::PushStyleColor(ImGuiCol_Text, colour);
    ImGui::TextUnformatted(text);
    ImGui::PopStyleColor();
}

float TagWidth(const char *label) {
    return std::floor(ImGui::CalcTextSize(label).x) + 8;
}

void TagAt(ImVec2 pos, const char *label, ImU32 colour) {
    pos = Floor(pos);
    ImDrawList *d = ImGui::GetWindowDrawList();
    Box(d, pos, {pos.x + TagWidth(label), pos.y + ImGui::GetTextLineHeight()}, colour);
    d->AddText({pos.x + 4, pos.y}, kInk, label);
}

void Tag(const char *label, ImU32 colour) {
    ImVec2 pos = ImGui::GetCursorScreenPos();
    ImGui::Dummy({TagWidth(label), ImGui::GetTextLineHeight()});
    TagAt(pos, label, colour);
}

void TextAt(ImVec2 pos, ImU32 colour, const char *text, float right) {
    pos = Floor(pos);
    ImVec4 clip = {pos.x, pos.y, right, pos.y + ImGui::GetTextLineHeight()};
    ImGui::GetWindowDrawList()->AddText(ImGui::GetFont(), ImGui::GetFontSize(), pos, colour, text, nullptr, 0,
                                        &clip);
}

void FolderIcon(ImVec2 pos, bool open) {
    ImVec2 p = Floor(pos);
    ImDrawList *d = ImGui::GetWindowDrawList();
    Box(d, {p.x, p.y + 1}, {p.x + 6, p.y + 3}, kForge);
    Box(d, {p.x, p.y + 3}, {p.x + 14, p.y + 12}, kForge);
    if (open)
        Box(d, {p.x + 2, p.y + 6}, {p.x + 14, p.y + 12}, kSpark);
    else
        Box(d, {p.x, p.y + 4}, {p.x + 14, p.y + 12}, kSpark);
    Box(d, {p.x, p.y + 11}, {p.x + 14, p.y + 12}, kForge);
}

void FileIcon(ImVec2 pos, ImU32 tint) {
    ImVec2 p = Floor(pos);
    ImDrawList *d = ImGui::GetWindowDrawList();
    Box(d, {p.x + 2, p.y}, {p.x + 9, p.y + 12}, kPaper);
    Box(d, {p.x + 9, p.y + 3}, {p.x + 12, p.y + 12}, kPaper);
    Box(d, {p.x + 9, p.y}, {p.x + 10, p.y + 3}, kMuted); // the folded corner
    Box(d, {p.x + 10, p.y + 2}, {p.x + 12, p.y + 3}, kMuted);
    Box(d, {p.x + 4, p.y + 5}, {p.x + 10, p.y + 6}, tint);
    Box(d, {p.x + 4, p.y + 8}, {p.x + 10, p.y + 9}, tint);
}

void Rule() {
    ImVec2 pos = Floor(ImGui::GetCursorScreenPos());
    float width = std::floor(ImGui::GetContentRegionAvail().x);
    ImGui::Dummy({width, 2});
    ImDrawList *d = ImGui::GetWindowDrawList();
    for (float x = 0; x + 2 <= width; x += 4)
        Box(d, {pos.x + x, pos.y}, {pos.x + x + 2, pos.y + 2}, kRaised);
}

void BeginCard(const char *id) {
    // ImGui draws a child's background and border into the parent's draw list, so the shadow
    // goes on a channel below them.
    ImDrawList *d = ImGui::GetWindowDrawList();
    d->ChannelsSplit(2);
    d->ChannelsSetCurrent(1);
    ImGui::BeginChild(id, {-3, 0}, ImGuiChildFlags_Borders | ImGuiChildFlags_AutoResizeY);
}

void EndCard() {
    ImGui::EndChild();
    ImVec2 a = Floor(ImGui::GetItemRectMin()), b = Floor(ImGui::GetItemRectMax());
    ImDrawList *d = ImGui::GetWindowDrawList();
    d->ChannelsSetCurrent(0);
    Box(d, {a.x + 3, a.y + 3}, {b.x + 3, b.y + 3}, Rgb(0x0c0d14));
    d->ChannelsMerge();
}

// 16x16 pixel art. '.' clear, L light, M metal, D dark metal, F forge, S spark.
static const char *const kAnvil[16] = {
    "................",
    "................",
    "...........S....",
    ".........S...S..",
    "...........F....",
    "................",
    "..LLLLLLLLLLLL..",
    "...MMMMMMMMMMM..",
    ".....MMMMMMMMM..",
    ".......MMMMM....",
    ".......DDDDD....",
    "......MMMMMMM...",
    "....MMMMMMMMMM..",
    "....DDDDDDDDDD..",
    "................",
    "................",
};

static ImU32 ArtColour(char c) {
    switch (c) {
    case 'L': return kPaper;
    case 'M': return kMuted;
    case 'D': return kRaised;
    case 'F': return kForge;
    case 'S': return kSpark;
    default: return 0;
    }
}

// Scales 16x16 art (with an optional ink outline and background) to `size`, nearest neighbour.
static std::vector<uint8_t> Render(unsigned size, bool template_image, bool tile) {
    ImU32 art[16][16];
    for (int y = 0; y < 16; ++y)
        for (int x = 0; x < 16; ++x)
            art[y][x] = template_image ? (kAnvil[y][x] != '.' ? IM_COL32(0, 0, 0, 255) : 0) : ArtColour(kAnvil[y][x]);
    if (!template_image) {
        // A one-pixel ink outline keeps the icon readable on light and dark trays.
        ImU32 outlined[16][16];
        std::memcpy(outlined, art, sizeof art);
        for (int y = 0; y < 16; ++y)
            for (int x = 0; x < 16; ++x) {
                if (art[y][x])
                    continue;
                bool edge = false;
                for (int dy = -1; dy <= 1; ++dy)
                    for (int dx = -1; dx <= 1; ++dx) {
                        int nx = x + dx, ny = y + dy;
                        if ((dx || dy) && nx >= 0 && ny >= 0 && nx < 16 && ny < 16 && art[ny][nx])
                            edge = true;
                    }
                if (edge)
                    outlined[y][x] = kInk;
            }
        std::memcpy(art, outlined, sizeof art);
    }
    if (tile)
        for (int y = 0; y < 16; ++y)
            for (int x = 0; x < 16; ++x) {
                bool border = x == 0 || y == 0 || x == 15 || y == 15;
                if (border)
                    art[y][x] = kRaised;
                else if (!art[y][x])
                    art[y][x] = kInk;
            }

    std::vector<uint8_t> pixels(size_t(size) * size * 4, 0);
    unsigned scale = size / 16 ? size / 16 : 1;
    unsigned offset = (size - 16 * scale) / 2;
    for (unsigned py = 0; py < 16 * scale; ++py)
        for (unsigned px = 0; px < 16 * scale; ++px) {
            ImU32 colour = art[py / scale][px / scale];
            uint8_t *p = &pixels[(size_t(py + offset) * size + px + offset) * 4];
            p[0] = uint8_t(colour >> IM_COL32_R_SHIFT);
            p[1] = uint8_t(colour >> IM_COL32_G_SHIFT);
            p[2] = uint8_t(colour >> IM_COL32_B_SHIFT);
            p[3] = uint8_t(colour >> IM_COL32_A_SHIFT);
        }
    return pixels;
}

std::vector<uint8_t> TrayIcon(unsigned size, bool template_image) {
    return Render(size, template_image, false);
}

std::vector<uint8_t> AppIcon(unsigned size) {
    return Render(size, false, true);
}

} // namespace theme
