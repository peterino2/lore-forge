// Data compiled into forge-desktop: the UI font and the licences `--licenses` prints.
// Built without -Werror: #embed is a Clang extension in C++.
#include <cstddef>

// IBM VGA 8x16 from The Ultimate Oldschool PC Font Pack by VileR, CC BY-SA 4.0.
extern const unsigned char kVgaFont[] = {
#embed "../../vendor/fonts/AcPlus_IBM_VGA_8x16.ttf"
};
extern const size_t kVgaFontSize = sizeof kVgaFont;

extern const char kFontLicense[] = {
#embed "../../vendor/fonts/oldschool-pc-fonts-LICENSE.txt"
    , 0};
extern const char kImguiLicense[] = {
#embed "../../vendor/imgui/LICENSE.txt"
    , 0};
extern const char kUhdkLicense[] = {
#embed "../../vendor/uhdk/LICENSE"
    , 0};
extern const char kGladLicense[] = {
#embed "../../vendor/uhdk/include/glad/LICENSE"
    , 0};
