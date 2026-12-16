#pragma once

#include <webgpu/webgpu.h>
#include <cstdint>
#include <unordered_map>
#include <vector>

enum FontFace : int {
  FontMono = 0,
  FontMonoSemibold = 1,
};

struct Glyph {
  float bearingX = 0, bearingY = 0;
  float w = 0, h = 0;
  float advance = 0;
  float u0 = 0, v0 = 0, u1 = 0, v1 = 0;
  bool valid = false;
};

class GlyphAtlas {
public:

#ifndef LT_TEXT_BITMAP

  static constexpr float kSdfRange = 4.0f;

  static constexpr float kOversample = 2.0f;
#else
  static constexpr float kSdfRange = 0.0f;
  static constexpr float kOversample = 1.0f;
#endif

  bool init(WGPUDevice device, const uint8_t* ttfBytes, size_t size,
            float fontSizeLogical, float dpr);
  bool init(WGPUDevice device, const char* ttfPath, float fontSizeLogical, float dpr);

  int addFace(const uint8_t* ttfBytes, size_t size);
  int addFace(const char* ttfPath);
  int faceCount() const { return (int)m_faces.size(); }

  void setDpr(float dpr);
  void setFontSize(float fontSizeLogical);

  const Glyph& glyph(int face, uint32_t codepoint);
  float measure(int face, const char* utf8);
  float lineHeight(int face = 0) const { return faceAt(face).lineH; }
  float ascent(int face = 0) const { return faceAt(face).ascent; }
  float descent(int face = 0) const { return faceAt(face).descent; }

  WGPUTextureView textureView() const { return m_view; }
  WGPUSampler sampler() const { return m_sampler; }
  float dpr() const { return m_dpr; }

  uint32_t generation() const { return m_generation; }

  void flush(WGPUQueue queue);

  int width() const { return m_W; }
  int height() const { return m_H; }

private:
  struct Face {
    std::vector<uint8_t> ttf;
    void* font = nullptr;
    float scale = 0.0f;
    float lineH = 0.0f, ascent = 0.0f, descent = 0.0f;
    Glyph ascii[128];
    Glyph fallback{};
    std::unordered_map<uint32_t, Glyph> extra;
  };

  const Face& faceAt(int face) const {
    return m_faces[(size_t)(face >= 0 && face < (int)m_faces.size() ? face : 0)];
  }
  bool loadFace(Face& f, const uint8_t* bytes, size_t size);
  void faceMetrics(Face& f);
  Glyph bake(int face, uint32_t codepoint);
  const Glyph& fallback(int face);
  void resetFaces();
  void reallocateTexture();
  void growAtlas();

  WGPUDevice m_device = nullptr;
  WGPUTexture m_tex = nullptr;
  WGPUTextureView m_view = nullptr;
  WGPUSampler m_sampler = nullptr;
  uint32_t m_generation = 0;

  std::vector<uint8_t> m_pixels;

  int m_W = 1024, m_H = 512;

  float m_fontSize = 13.0f;
  float m_dpr = 1.0f;

  int m_penX = 0, m_penY = 0, m_shelfH = 0;
  int m_dirtyY0 = 0, m_dirtyY1 = 0;
  std::vector<Face> m_faces;
};

inline uint32_t utf8_next(const char*& s) {
  unsigned char c = (unsigned char)*s;
  if (c < 0x80) {
    ++s;
    return c;
  }
  int need = 0;
  uint32_t r = 0;
  if (c >= 0xC2 && c <= 0xDF) {
    need = 1; r = c & 0x1F;
  } else if (c >= 0xE0 && c <= 0xEF) {
    need = 2; r = c & 0x0F;
  } else if (c >= 0xF0 && c <= 0xF4) {
    need = 3; r = c & 0x07;
  } else {
    ++s;
    return 0xFFFD;
  }
  for (int i = 0; i < need; ++i) {
    unsigned char b = (unsigned char)s[i + 1];
    if ((b & 0xC0) != 0x80) {
      ++s;
      return 0xFFFD;
    }
    r = (r << 6) | (b & 0x3F);
  }
  s += need + 1;
  return r;
}
