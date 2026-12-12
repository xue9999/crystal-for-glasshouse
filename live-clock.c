#define _POSIX_C_SOURCE 200809L
#include <stdint.h>
#include <string.h>
#include <time.h>

#include <ft2build.h>
#include FT_FREETYPE_H
#include FT_MULTIPLE_MASTERS_H

struct local_clock {
    int minute, weekday, day, month;
};

int liquid_clock_read(struct local_clock *clock)
{
    time_t now = time(NULL);
    struct tm local;
    // Apply the OS timezone rules, including daylight saving time.
    tzset();
    if (now == (time_t)-1 || !localtime_r(&now, &local))
        return -1;
    // Use one snapshot so the date and time always agree at midnight.
    clock->minute = local.tm_hour * 60 + local.tm_min;
    clock->weekday = local.tm_wday;
    clock->day = local.tm_mday;
    clock->month = local.tm_mon;
    return 0;
}

int liquid_clock_raster(const char *font, const char *text, int width,
                        int height, int font_size, int letter_spacing,
                        uint8_t *coverage)
{
    static const char *names[] = {
        "zero.tf", "one.tf", "two.tf", "three.tf", "four.tf", "five.tf",
        "six.tf", "seven.tf", "eight.tf", "nine.tf"
    };
    FT_Library library;
    if (FT_Init_FreeType(&library))
        return -1;

    int result = -1;
    FT_Face face;
    if (FT_New_Face(library, font, 0, &face))
        goto library_out;
    FT_Fixed weight = 450 * 65536L;
    if (FT_Set_Var_Design_Coordinates(face, 1, &weight))
        goto face_out;

    FT_UInt glyphs[8];
    FT_Pos advances[8];
    size_t count = strlen(text);
    const char *space = strchr(text, ' ');
    size_t marker = space ? (size_t)(space - text + 1) : count;
    if (count > sizeof(glyphs) / sizeof(*glyphs))
        goto face_out;

    FT_Pos advance = 0;
    FT_Pos top = 0, bottom = 0;
    const FT_Int32 flags = FT_LOAD_NO_HINTING | FT_LOAD_NO_BITMAP;
    // Centre the full tabular set once per raster. A rounded digit entering or
    // leaving the time must not shift the baseline of unchanged digits or AM/PM.
    FT_UInt digits[10];
    int digit_size = space ? font_size * 87 / 100 : font_size;
    if (FT_Set_Char_Size(face, 0, digit_size, 72, 72))
        goto face_out;
    for (size_t i = 0; i < sizeof(digits) / sizeof(*digits); i++) {
        digits[i] = FT_Get_Name_Index(face, names[i]);
        if (!digits[i] || FT_Load_Glyph(face, digits[i], flags))
            goto face_out;
        FT_Glyph_Metrics metrics = face->glyph->metrics;
        if (metrics.horiBearingY > top)
            top = metrics.horiBearingY;
        if (metrics.horiBearingY - metrics.height < bottom)
            bottom = metrics.horiBearingY - metrics.height;
    }

    for (size_t i = 0; i < count; i++) {
        if (text[i] == ' ') {
            glyphs[i] = 0;
            advances[i] = -2 * letter_spacing;
            advance += advances[i];
            continue;
        }
        if (text[i] >= '0' && text[i] <= '9')
            glyphs[i] = digits[text[i] - '0'];
        else
            glyphs[i] = FT_Get_Char_Index(face, text[i]);
        int size = i < marker ? digit_size : font_size * 28 / 100;
        if (i == marker) {
            FT_Fixed marker_weight = 535 * 65536L;
            if (FT_Set_Var_Design_Coordinates(face, 1, &marker_weight))
                goto face_out;
        }
        if (FT_Set_Char_Size(face, 0, size, 72, 72))
            goto face_out;
        if (!glyphs[i] || FT_Load_Glyph(face, glyphs[i], flags))
            goto face_out;
        advances[i] = face->glyph->advance.x + (i < marker ? letter_spacing : 0);
        advance += advances[i];
    }

    if (FT_Set_Var_Design_Coordinates(face, 1, &weight))
        goto face_out;

    FT_Vector pen = { (width * 64 - advance) / 2,
                      (height * 64 - top - bottom) / 2 };
    for (size_t i = 0; i < count; i++) {
        if (!glyphs[i]) {
            pen.x += advances[i];
            continue;
        }
        int size = i < marker ? digit_size : font_size * 28 / 100;
        if (i == marker) {
            FT_Fixed marker_weight = 535 * 65536L;
            if (FT_Set_Var_Design_Coordinates(face, 1, &marker_weight))
                goto face_out;
        }
        if (FT_Set_Char_Size(face, 0, size, 72, 72))
            goto face_out;
        FT_Set_Transform(face, NULL, &pen);
        if (FT_Load_Glyph(face, glyphs[i], flags | FT_LOAD_RENDER))
            goto face_out;
        FT_GlyphSlot slot = face->glyph;
        FT_Bitmap bitmap = slot->bitmap;
        if (bitmap.pixel_mode != FT_PIXEL_MODE_GRAY || bitmap.pitch < 0 ||
            slot->bitmap_left < 0 || slot->bitmap_top > height ||
            slot->bitmap_left + (int)bitmap.width > width ||
            height - slot->bitmap_top + (int)bitmap.rows > height)
            goto face_out;
        for (unsigned int row = 0; row < bitmap.rows; row++) {
            size_t target = (height - slot->bitmap_top + row) * width + slot->bitmap_left;
            memcpy(coverage + target, bitmap.buffer + row * bitmap.pitch, bitmap.width);
        }
        pen.x += advances[i];
    }
    result = 0;
face_out:
    FT_Done_Face(face);
library_out:
    FT_Done_FreeType(library);
    return result;
}

// Rust passes Unicode scalar values. Fit a single line by advance, with an
// ellipsis for long place names. Draw at twice the final screen resolution.
int liquid_caption_line(const char *font, const uint32_t *text, int count,
                        int size, int weight, int width, int height,
                        int baseline, uint8_t *coverage)
{
    if (count < 1 || count > 80 || width < size || height < 1)
        return -1;
    FT_Library library;
    if (FT_Init_FreeType(&library))
        return -1;
    int result = -1;
    FT_Face face;
    if (FT_New_Face(library, font, 0, &face))
        goto library_out;
    FT_Fixed axis = weight * 65536L;
    if (FT_Set_Var_Design_Coordinates(face, 1, &axis) ||
        FT_Set_Pixel_Sizes(face, 0, size))
        goto face_out;
    FT_UInt ids[80];
    FT_Pos positions[81] = {0};
    const FT_Int32 flags = FT_LOAD_NO_HINTING | FT_LOAD_NO_BITMAP;
    for (int i = 0; i < count; ++i) {
        ids[i] = FT_Get_Char_Index(face, text[i]);
        if (!ids[i] || FT_Load_Glyph(face, ids[i], flags))
            goto face_out;
        positions[i + 1] = positions[i] + face->glyph->advance.x;
        if (positions[i + 1] > (width - 4) * 64) {
            FT_UInt dots = FT_Get_Char_Index(face, 0x2026);
            if (!dots || FT_Load_Glyph(face, dots, flags))
                goto face_out;
            while (i > 0 && positions[i] + face->glyph->advance.x > (width - 4) * 64)
                --i;
            ids[i] = dots;
            count = i + 1;
            positions[count] = positions[i] + face->glyph->advance.x;
            break;
        }
    }
    for (int i = 0; i < count; ++i) {
        FT_Vector pen = {positions[i] + 2 * 64, 0};
        FT_Set_Transform(face, NULL, &pen);
        if (FT_Load_Glyph(face, ids[i], flags | FT_LOAD_RENDER))
            goto face_out;
        FT_GlyphSlot slot = face->glyph;
        FT_Bitmap bitmap = slot->bitmap;
        if (bitmap.pixel_mode != FT_PIXEL_MODE_GRAY || bitmap.pitch < 0)
            goto face_out;
        for (int row = 0; row < (int)bitmap.rows; ++row) {
            int y = baseline - slot->bitmap_top + row;
            if (y < 0 || y >= height)
                continue;
            for (int col = 0; col < (int)bitmap.width; ++col) {
                int x = slot->bitmap_left + col;
                if (x < 0 || x >= width)
                    continue;
                uint8_t alpha = bitmap.buffer[row * bitmap.pitch + col];
                if (alpha > coverage[y * width + x])
                    coverage[y * width + x] = alpha;
            }
        }
    }
    result = (positions[count] + 63) / 64 + 4;
face_out:
    FT_Done_Face(face);
library_out:
    FT_Done_FreeType(library);
    return result;
}
