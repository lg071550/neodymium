#pragma once

#include "color.h"
#include "effects.h"
#include "glyph_atlas.h"
#include "image_batch.h"
#include "line_batch.h"
#include "quad_batch.h"
#include "text_batch.h"

#include <vector>

struct Rect {
  float x = 0, y = 0, w = 0, h = 0;

  bool contains(float px, float py) const {
    return px >= x && px < x + w && py >= y && py < y + h;
  }
  Rect inset(float p) const { return {x + p, y + p, w - 2 * p, h - 2 * p}; }
  Rect intersect(Rect o) const {
    float nx = x > o.x ? x : o.x;
    float ny = y > o.y ? y : o.y;
    float nr = (x + w < o.x + o.w ? x + w : o.x + o.w);
    float nb = (y + h < o.y + o.h ? y + h : o.y + o.h);
    return {nx, ny, nr > nx ? nr - nx : 0, nb > ny ? nb - ny : 0};
  }
};

struct DrawCmd {
  Rect clip;
  uint32_t quad0 = 0, quadN = 0;
  uint32_t image0 = 0, imageN = 0;
  uint32_t glyph0 = 0, glyphN = 0;
  uint32_t shadow0 = 0, shadowN = 0;
  uint32_t line0 = 0, lineN = 0;
  int32_t backdrop = -1;
};

class DrawList {
public:
  enum Align { Left, Center, Right };
  enum class LineStyle { Solid, Dashed, Dotted };

  void setAtlas(GlyphAtlas* atlas) { m_atlas = atlas; }
  void reset();

  enum class Quality { Full, Fast };
  void setQuality(Quality q) { m_quality = q; }
  Quality quality() const { return m_quality; }

  void setTextShadowColor(Color c) { m_textShadow = c; }

  void setFont(int face) { m_face = face; }
  int font() const { return m_face; }

  void setTextScale(float s) { m_textScale = s > 0.0f ? s : 1.0f; }
  float textScale() const { return m_textScale; }

  void setTracking(float px) { m_tracking = px; }
  float tracking() const { return m_tracking; }

  void setPixelSnap(bool on) { m_snap = on; }
  bool pixelSnap() const { return m_snap; }

  void pushClip(Rect r);
  void popClip();
  Rect currentClip() const;

  void breakCmd();

  void rect(Rect r, Color c, float radius = 0);

  void rectExact(Rect r, Color c, float radius = 0);

  void rectTile(Rect r, Color c);
  void rectTileGradientH(Rect r, Color left, Color right, bool dither = false);

  void rectGradientH(Rect r, Color left, Color right, float radius = 0);

  void rectGradientHDithered(Rect r, Color left, Color right, float radius = 0);

  void rectGradientV(Rect r, Color top, Color bottom, float radius = 0);

  void radialGradient(Rect r, Color inner, Color outer, float stop0 = 0.0f, float stop1 = 1.0f);

  void backdropBlur(Rect r, float radius, float blur, float opacity = 1.0f);
  void rectOutline(Rect r, Color c, float t = 1.0f, float radius = 0);

  void shadow(Rect r, float radius, float blur, float dy, Color c);
  void line(float x0, float y0, float x1, float y1, Color c, float thickness = 1.0f);

  void linePattern(float x0, float y0, float x1, float y1, Color c,
                   float thickness, LineStyle style, float phase = 0.0f);

  void polyline(const float* xy, int count, Color c, float thickness = 1.0f);

  void polylineGlow(const float* xy, int count, Color c, float thickness, float blur);

  void trapezoid(float x0, float yTop0, float yBot0, float x1, float yTop1,
                 float yBot1, Color c);

  void seriesBand(const float* x, const float* yTop, const float* yBot, int n, Color c);

  void circle(float cx, float cy, float r, Color c);
  void circleOutline(float cx, float cy, float r, Color c, float t = 1.0f);

  void image(Rect r, Rect uv, float radius = 0, Color tint = Color{1, 1, 1, 1});

  void text(float x, float baselineY, const char* s, Color c, bool shadow = false);
  void textAligned(Rect r, const char* s, Color c, Align align = Left, float padX = 0,
                   bool shadow = false);

  void textFit(Rect r, const char* s, Color c, Align align = Left, float padX = 0,
               bool shadow = false);

  float measure(const char* s);
  float lineHeight() const;
  float ascent() const;

  std::vector<QuadInstance> quads;
  std::vector<GlyphInstance> glyphs;
  std::vector<GlyphInstance> glyphShadows;
  std::vector<LineInstance> lines;
  std::vector<ImageInstance> images;
  std::vector<BackdropInstance> backdrops;
  std::vector<DrawCmd> cmds;

private:
  void touch();
  Rect snap(Rect r) const;

  void emitLine(float x0, float y0, float x1, float y1, Color c, float thickness);

  void fastLine(float x0, float y0, float x1, float y1, Color c, float thickness);
  void polylineImpl(const float* xy, int count, Color c, float thickness, float blur);

  float collectGlyphs(const char* s);

  void emitCachedText(float x, float baselineY, Color c, bool shadow);

  void emitAlignedText(Rect r, float w, Color c, Align align, float padX, bool shadow);

  GlyphAtlas* m_atlas = nullptr;
  int m_face = FontMono;
  float m_textScale = 1.0f;
  float m_tracking = 0.0f;
  Quality m_quality = Quality::Full;
  bool m_snap = false;
  Color m_textShadow = {0.05f, 0.05f, 0.08f, 0.55f};
  std::vector<Rect> m_clip;

  std::vector<const Glyph*> m_glyphCache;

  size_t m_hiQuads = 0, m_hiGlyphs = 0, m_hiShadows = 0, m_hiLines = 0, m_hiCmds = 0;
};
