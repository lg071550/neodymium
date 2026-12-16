#include "glyph_atlas.h"

#include <cstdio>
#include <cstring>

#define STB_TRUETYPE_IMPLEMENTATION
#include "stb/stb_truetype.h"

static const int kMaxAtlasH = 4096;

#ifndef LT_TEXT_BITMAP
static float sdfPixelDistScale() {
  return 127.0f / (GlyphAtlas::kSdfRange * GlyphAtlas::kOversample);
}
#endif

static void freeGlyphRaster(unsigned char* raster) {
#ifndef LT_TEXT_BITMAP
  stbtt_FreeSDF(raster, nullptr);
#else
  (void)raster;
#endif
}

static bool readTtf(const char* path, std::vector<uint8_t>& out) {
  FILE* f = fopen(path, "rb");
  if (!f) {
    fprintf(stderr, "font: cannot open %s\n", path);
    return false;
  }
  fseek(f, 0, SEEK_END);
  long n = ftell(f);
  fseek(f, 0, SEEK_SET);
  out.resize((size_t)n);
  bool ok = fread(out.data(), 1, (size_t)n, f) == (size_t)n;
  fclose(f);
  if (!ok) fprintf(stderr, "font: short read on %s\n", path);
  return ok;
}

bool GlyphAtlas::loadFace(Face& f, const uint8_t* bytes, size_t size) {
  f.ttf.assign(bytes, bytes + size);
  auto* info = new stbtt_fontinfo;
  if (!stbtt_InitFont(info, f.ttf.data(), stbtt_GetFontOffsetForIndex(f.ttf.data(), 0))) {
    fprintf(stderr, "font: stbtt_InitFont failed\n");
    delete info;
    return false;
  }
  f.font = info;
  return true;
}

bool GlyphAtlas::init(WGPUDevice device, const char* ttfPath, float fontSizeLogical,
                      float dpr) {
  std::vector<uint8_t> bytes;
  if (!readTtf(ttfPath, bytes)) return false;
  return init(device, bytes.data(), bytes.size(), fontSizeLogical, dpr);
}

bool GlyphAtlas::init(WGPUDevice device, const uint8_t* ttfBytes, size_t size,
                      float fontSizeLogical, float dpr) {
  m_device = device;
  m_fontSize = fontSizeLogical;

  Face f0;
  if (!loadFace(f0, ttfBytes, size)) return false;
  m_faces.clear();
  m_faces.push_back(std::move(f0));

  m_pixels.assign((size_t)m_W * m_H * 4, 0);
  reallocateTexture();

  WGPUSamplerDescriptor sd = {};
  sd.addressModeU = WGPUAddressMode_ClampToEdge;
  sd.addressModeV = WGPUAddressMode_ClampToEdge;
  sd.addressModeW = WGPUAddressMode_ClampToEdge;
  sd.magFilter = WGPUFilterMode_Linear;
  sd.minFilter = WGPUFilterMode_Linear;
  sd.mipmapFilter = WGPUMipmapFilterMode_Nearest;
  sd.maxAnisotropy = 1;
  m_sampler = wgpuDeviceCreateSampler(device, &sd);

  setDpr(dpr);
  return true;
}

int GlyphAtlas::addFace(const char* ttfPath) {
  std::vector<uint8_t> bytes;
  if (!readTtf(ttfPath, bytes)) return -1;
  return addFace(bytes.data(), bytes.size());
}

int GlyphAtlas::addFace(const uint8_t* ttfBytes, size_t size) {
  if (m_faces.empty()) return -1;
  Face f;
  if (!loadFace(f, ttfBytes, size)) return -1;
  faceMetrics(f);
  m_faces.push_back(std::move(f));
  return (int)m_faces.size() - 1;
}

void GlyphAtlas::faceMetrics(Face& f) {
  auto* info = static_cast<stbtt_fontinfo*>(f.font);
  f.scale = stbtt_ScaleForPixelHeight(info, m_fontSize * m_dpr * kOversample);

  int ascent = 0, descent = 0, lineGap = 0;
  stbtt_GetFontVMetrics(info, &ascent, &descent, &lineGap);
  f.ascent = ascent * f.scale / (m_dpr * kOversample);
  f.descent = -descent * f.scale / (m_dpr * kOversample);
  f.lineH = (ascent - descent + lineGap) * f.scale / (m_dpr * kOversample);
}

void GlyphAtlas::setDpr(float dpr) {
  m_dpr = dpr;
  for (Face& f : m_faces) faceMetrics(f);
  resetFaces();
}

void GlyphAtlas::setFontSize(float fontSizeLogical) {
  m_fontSize = fontSizeLogical;
  setDpr(m_dpr);
}

void GlyphAtlas::resetFaces() {
  memset(m_pixels.data(), 0, m_pixels.size());
  for (Face& f : m_faces) {
    for (Glyph& g : f.ascii) g = Glyph{};
    f.extra.clear();
    f.fallback = Glyph{};
  }
  m_penX = m_penY = m_shelfH = 0;
  m_dirtyY0 = 0;
  m_dirtyY1 = m_H;
}

const Glyph& GlyphAtlas::glyph(int face, uint32_t cp) {
  if (face < 0 || face >= (int)m_faces.size()) face = 0;
  Face& f = m_faces[(size_t)face];
  if (cp < 128) {
    Glyph& slot = f.ascii[cp];
    if (!slot.valid) slot = bake(face, cp);
    return slot;
  }
  auto it = f.extra.find(cp);
  if (it == f.extra.end()) it = f.extra.emplace(cp, bake(face, cp)).first;
  return it->second;
}

const Glyph& GlyphAtlas::fallback(int face) {
  Face& f = m_faces[(size_t)face];
  if (!f.fallback.valid) f.fallback = bake(face, '?');
  return f.fallback;
}

Glyph GlyphAtlas::bake(int face, uint32_t cp) {
  Face& f = m_faces[(size_t)face];
  auto* info = static_cast<stbtt_fontinfo*>(f.font);
  Glyph g{};

  int gi = stbtt_FindGlyphIndex(info, (int)cp);
  if (gi == 0 && cp != ' ' && cp != '?') return fallback(face);

  int advance = 0;
  stbtt_GetGlyphHMetrics(info, gi, &advance, nullptr);
  g.advance = advance * f.scale / (m_dpr * kOversample);
  g.valid = true;

  int x0 = 0, y0 = 0, x1 = 0, y1 = 0;
  stbtt_GetGlyphBitmapBox(info, gi, f.scale, f.scale, &x0, &y0, &x1, &y1);
  if (x1 <= x0 || y1 <= y0) return g;

  int w = 0, h = 0, xoff = 0, yoff = 0;
  unsigned char* sdf = nullptr;
  std::vector<uint8_t> owned;
#ifdef LT_TEXT_BITMAP
  w = x1 - x0; h = y1 - y0; xoff = x0; yoff = y0;
  owned.resize((size_t)w * h);
  stbtt_MakeGlyphBitmap(info, owned.data(), w, h, w, f.scale, f.scale, gi);
  sdf = owned.data();
#else
  sdf = stbtt_GetGlyphSDF(info, f.scale, gi, (int)(kSdfRange * kOversample), 128,
                          sdfPixelDistScale(), &w, &h, &xoff, &yoff);
  if (!sdf) return g;
  if (w <= 0 || h <= 0) {
    freeGlyphRaster(sdf);
    return g;
  }
#endif

  const float toLogical = 1.0f / (m_dpr * kOversample);
  g.bearingX = xoff * toLogical;
  g.bearingY = yoff * toLogical;
  g.w = w * toLogical;
  g.h = h * toLogical;

  if (m_penX + w + 1 > m_W) {
    m_penX = 0;
    m_penY += m_shelfH + 1;
    m_shelfH = 0;
  }
  if (m_penY + h + 1 > m_H) {
    if (m_H >= kMaxAtlasH) {
      freeGlyphRaster(sdf);
      if (cp != '?') return fallback(face);
      Glyph e{};
      e.valid = true;
      e.advance = g.advance;
      return e;
    }
    growAtlas();
  }

  uint8_t* dst = m_pixels.data() + ((size_t)m_penY * m_W + (size_t)m_penX) * 4;
  for (int y = 0; y < h; ++y) {
    const unsigned char* src = sdf + (size_t)y * w;
    uint8_t* row = dst + (size_t)y * m_W * 4;
    for (int x = 0; x < w; ++x) {
      uint8_t v = src[x];
      row[(size_t)x * 4 + 0] = v;
      row[(size_t)x * 4 + 1] = v;
      row[(size_t)x * 4 + 2] = v;
      row[(size_t)x * 4 + 3] = 255;
    }
  }
  freeGlyphRaster(sdf);

  g.u0 = (float)m_penX / m_W;
  g.v0 = (float)m_penY / m_H;
  g.u1 = (float)(m_penX + w) / m_W;
  g.v1 = (float)(m_penY + h) / m_H;

  if (m_penY < m_dirtyY0) m_dirtyY0 = m_penY;
  if (m_penY + h > m_dirtyY1) m_dirtyY1 = m_penY + h;

  m_penX += w + 1;
  if (h > m_shelfH) m_shelfH = h;
  return g;
}

void GlyphAtlas::reallocateTexture() {
  if (m_view) {
    wgpuTextureViewRelease(m_view);
    m_view = nullptr;
  }
  if (m_tex) {
    wgpuTextureRelease(m_tex);
    m_tex = nullptr;
  }
  WGPUTextureDescriptor td = {};
  td.size = {(uint32_t)m_W, (uint32_t)m_H, 1};
  td.format = WGPUTextureFormat_RGBA8Unorm;
  td.usage = WGPUTextureUsage_TextureBinding | WGPUTextureUsage_CopyDst;
  td.dimension = WGPUTextureDimension_2D;
  td.mipLevelCount = 1;
  td.sampleCount = 1;
  m_tex = wgpuDeviceCreateTexture(m_device, &td);
  m_view = wgpuTextureCreateView(m_tex, nullptr);
  ++m_generation;
}

void GlyphAtlas::growAtlas() {

  int oldH = m_H;
  int newH = m_H * 2 > kMaxAtlasH ? kMaxAtlasH : m_H * 2;

  m_pixels.resize((size_t)m_W * newH * 4, 0);
  m_H = newH;
  reallocateTexture();

  float sy = (float)oldH / newH;
  for (Face& f : m_faces) {
    for (Glyph& gg : f.ascii) {
      gg.v0 *= sy;
      gg.v1 *= sy;
    }
    for (auto& kv : f.extra) {
      Glyph& gg = kv.second;
      gg.v0 *= sy;
      gg.v1 *= sy;
    }
    f.fallback.v0 *= sy;
    f.fallback.v1 *= sy;
  }

  m_dirtyY0 = 0;
  m_dirtyY1 = newH;
}

float GlyphAtlas::measure(int face, const char* utf8) {
  if (!utf8) return 0;
  if (face < 0 || face >= (int)m_faces.size()) face = 0;
  float w = 0;
  const char* s = utf8;
  while (*s) w += glyph(face, utf8_next(s)).advance;
  return w;
}

void GlyphAtlas::flush(WGPUQueue queue) {
  if (m_dirtyY1 <= m_dirtyY0) return;
  uint32_t rows = (uint32_t)(m_dirtyY1 - m_dirtyY0);

  WGPUTexelCopyTextureInfo dst = {};
  dst.texture = m_tex;
  dst.mipLevel = 0;
  dst.origin = {0, (uint32_t)m_dirtyY0, 0};
  dst.aspect = WGPUTextureAspect_All;

  WGPUTexelCopyBufferLayout layout = {};
  layout.offset = 0;
  layout.bytesPerRow = m_W * 4;
  layout.rowsPerImage = rows;

  WGPUExtent3D extent = {(uint32_t)m_W, rows, 1};
  wgpuQueueWriteTexture(queue, &dst, m_pixels.data() + (size_t)m_dirtyY0 * m_W * 4,
                        (size_t)rows * m_W * 4, &layout, &extent);

  m_dirtyY0 = m_H;
  m_dirtyY1 = 0;
}
