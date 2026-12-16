#include "draw_list.h"

#include <cmath>

static const float kShadowOffsetY = 1.0f;
static const float kShadowSoftness = 2.0f;

static const float kFastShadowFringe = 4.0f;

void DrawList::reset() {

  m_hiQuads = quads.size();
  m_hiGlyphs = glyphs.size();
  m_hiShadows = glyphShadows.size();
  m_hiLines = lines.size();
  m_hiCmds = cmds.size();
  quads.clear();
  glyphs.clear();
  glyphShadows.clear();
  lines.clear();
  images.clear();
  backdrops.clear();
  cmds.clear();
  m_clip.clear();
  m_tracking = 0.0f;
  if (quads.capacity() < m_hiQuads) quads.reserve(m_hiQuads);
  if (glyphs.capacity() < m_hiGlyphs) glyphs.reserve(m_hiGlyphs);
  if (glyphShadows.capacity() < m_hiShadows) glyphShadows.reserve(m_hiShadows);
  if (lines.capacity() < m_hiLines) lines.reserve(m_hiLines);
  if (cmds.capacity() < m_hiCmds) cmds.reserve(m_hiCmds);
}

void DrawList::pushClip(Rect r) {
  Rect c = m_clip.empty() ? r : m_clip.back().intersect(r);
  m_clip.push_back(c);
}

void DrawList::popClip() {
  if (!m_clip.empty()) m_clip.pop_back();
}

Rect DrawList::currentClip() const {
  return m_clip.empty() ? Rect{0, 0, 1e9f, 1e9f} : m_clip.back();
}

void DrawList::breakCmd() {
  DrawCmd cmd{};
  cmd.clip = currentClip();
  cmd.quad0 = (uint32_t)quads.size();
  cmd.image0 = (uint32_t)images.size();
  cmd.glyph0 = (uint32_t)glyphs.size();
  cmd.shadow0 = (uint32_t)glyphShadows.size();
  cmd.line0 = (uint32_t)lines.size();
  cmds.push_back(cmd);
}

void DrawList::touch() {
  Rect c = currentClip();
  if (cmds.empty() || cmds.back().clip.x != c.x || cmds.back().clip.y != c.y ||
      cmds.back().clip.w != c.w || cmds.back().clip.h != c.h) {
    DrawCmd cmd{};
    cmd.clip = c;
    cmd.quad0 = (uint32_t)quads.size();
    cmd.image0 = (uint32_t)images.size();
    cmd.glyph0 = (uint32_t)glyphs.size();
    cmd.shadow0 = (uint32_t)glyphShadows.size();
    cmd.line0 = (uint32_t)lines.size();
    cmds.push_back(cmd);
  }
}

static void setQuadColors(QuadInstance& q, Color c) {
  q.color[0] = c.r;
  q.color[1] = c.g;
  q.color[2] = c.b;
  q.color[3] = c.a;
  q.color2[0] = c.r;
  q.color2[1] = c.g;
  q.color2[2] = c.b;
  q.color2[3] = c.a;
}

Rect DrawList::snap(Rect r) const {
  if (!m_snap) return r;
  const float d = m_atlas ? m_atlas->dpr() : 1.0f;
  const float x0 = std::round(r.x * d) / d, y0 = std::round(r.y * d) / d;
  float x1 = std::round((r.x + r.w) * d) / d, y1 = std::round((r.y + r.h) * d) / d;

  if (r.w > 0 && x1 <= x0) x1 = x0 + 1.0f / d;
  if (r.h > 0 && y1 <= y0) y1 = y0 + 1.0f / d;
  return {x0, y0, x1 - x0, y1 - y0};
}

void DrawList::rect(Rect r, Color c, float radius) {
  if (r.w < 0) { r.x += r.w; r.w = -r.w; }
  if (r.h < 0) { r.y += r.h; r.h = -r.h; }
  rectExact(snap(r), c, radius);
}

void DrawList::rectExact(Rect r, Color c, float radius) {

  if (r.w < 0) { r.x += r.w; r.w = -r.w; }
  if (r.h < 0) { r.y += r.h; r.h = -r.h; }
  touch();
  QuadInstance q{};
  q.rect[0] = r.x;
  q.rect[1] = r.y;
  q.rect[2] = r.w;
  q.rect[3] = r.h;
  setQuadColors(q, c);
  q.params[0] = radius;
  quads.push_back(q);
  cmds.back().quadN++;
}

void DrawList::rectTile(Rect r, Color c) {
  rectTileGradientH(r, c, c);
}

void DrawList::rectTileGradientH(Rect r, Color a, Color b, bool dither) {
  if (!std::isfinite(r.x) || !std::isfinite(r.y) ||
      !std::isfinite(r.w) || !std::isfinite(r.h) || r.w <= 0 || r.h <= 0) return;
  rectGradientH(r, a, b);
  quads.back().params2[2] = 1.0f;
  quads.back().params2[1] = dither ? 1.0f : 0.0f;
}

void DrawList::rectGradientH(Rect r, Color a, Color b, float radius) {
  r = snap(r);
  touch();
  QuadInstance q{};
  q.rect[0] = r.x;
  q.rect[1] = r.y;
  q.rect[2] = r.w;
  q.rect[3] = r.h;
  q.color[0] = a.r;
  q.color[1] = a.g;
  q.color[2] = a.b;
  q.color[3] = a.a;
  q.color2[0] = b.r;
  q.color2[1] = b.g;
  q.color2[2] = b.b;
  q.color2[3] = b.a;
  q.params[0] = radius;
  quads.push_back(q);
  cmds.back().quadN++;
}

void DrawList::rectGradientHDithered(Rect r, Color a, Color b, float radius) {
  r = snap(r);
  touch();
  QuadInstance q{};
  q.rect[0] = r.x;
  q.rect[1] = r.y;
  q.rect[2] = r.w;
  q.rect[3] = r.h;
  q.color[0] = a.r;
  q.color[1] = a.g;
  q.color[2] = a.b;
  q.color[3] = a.a;
  q.color2[0] = b.r;
  q.color2[1] = b.g;
  q.color2[2] = b.b;
  q.color2[3] = b.a;
  q.params[0] = radius;
  q.params2[1] = 1.0f;
  quads.push_back(q);
  cmds.back().quadN++;
}

void DrawList::radialGradient(Rect r, Color a, Color b, float stop0, float stop1) {
  if (r.w <= 0 || r.h <= 0) return;
  touch();
  QuadInstance q{};
  q.rect[0] = r.x;
  q.rect[1] = r.y;
  q.rect[2] = r.w;
  q.rect[3] = r.h;
  q.color[0] = a.r;
  q.color[1] = a.g;
  q.color[2] = a.b;
  q.color[3] = a.a;
  q.color2[0] = b.r;
  q.color2[1] = b.g;
  q.color2[2] = b.b;
  q.color2[3] = b.a;
  q.params2[0] = 3.0f;
  q.params2[1] = 1.0f;
  q.params2[2] = stop0;
  q.params2[3] = stop1;
  quads.push_back(q);
  cmds.back().quadN++;
}

void DrawList::backdropBlur(Rect r, float radius, float blur, float opacity) {
  if (r.w <= 0 || r.h <= 0 || opacity <= 0.0f) return;
  BackdropInstance b{};
  b.rect[0] = r.x;
  b.rect[1] = r.y;
  b.rect[2] = r.w;
  b.rect[3] = r.h;
  b.params[0] = radius;
  b.params[1] = opacity;
  b.params[2] = blur;
  backdrops.push_back(b);
  breakCmd();
  cmds.back().backdrop = (int32_t)backdrops.size() - 1;
}

void DrawList::rectGradientV(Rect r, Color a, Color b, float radius) {
  r = snap(r);
  touch();
  QuadInstance q{};
  q.rect[0] = r.x;
  q.rect[1] = r.y;
  q.rect[2] = r.w;
  q.rect[3] = r.h;
  q.color[0] = a.r;
  q.color[1] = a.g;
  q.color[2] = a.b;
  q.color[3] = a.a;
  q.color2[0] = b.r;
  q.color2[1] = b.g;
  q.color2[2] = b.b;
  q.color2[3] = b.a;
  q.params[0] = radius;
  q.params2[0] = 1.0f;
  q.params2[1] = 1.5f;
  quads.push_back(q);
  cmds.back().quadN++;
}

void DrawList::rectOutline(Rect r, Color c, float t, float radius) {
  r = snap(r);
  touch();
  QuadInstance q{};
  q.rect[0] = r.x;
  q.rect[1] = r.y;
  q.rect[2] = r.w;
  q.rect[3] = r.h;
  setQuadColors(q, c);
  q.params[0] = radius;
  q.params[1] = t;
  quads.push_back(q);
  cmds.back().quadN++;
}

void DrawList::shadow(Rect r, float radius, float blur, float dy, Color c) {
  touch();
  float soft = blur;
  if (m_quality == Quality::Fast && soft > kFastShadowFringe) {

    soft = kFastShadowFringe;
  }
  QuadInstance q{};
  q.rect[0] = r.x;
  q.rect[1] = r.y + dy;
  q.rect[2] = r.w;
  q.rect[3] = r.h;
  setQuadColors(q, c);
  q.params[0] = radius;
  q.params[1] = 0;
  q.params[2] = soft;
  q.params[3] = soft;
  q.params2[1] = 1.5f;
  quads.push_back(q);
  cmds.back().quadN++;
}

void DrawList::line(float x0, float y0, float x1, float y1, Color c, float thickness) {
  if (x0 == x1 && y0 == y1) {

    float h = thickness * 0.5f;
    rect({x0 - h, y0 - h, thickness, thickness}, c);
    return;
  }
  if (m_quality == Quality::Fast) fastLine(x0, y0, x1, y1, c, thickness);
  else emitLine(x0, y0, x1, y1, c, thickness);
}

void DrawList::linePattern(float x0, float y0, float x1, float y1, Color c,
                           float thickness, LineStyle style, float phase) {
  if (style == LineStyle::Solid) {
    line(x0, y0, x1, y1, c, thickness);
    return;
  }
  const float dx = x1 - x0, dy = y1 - y0;
  const float length = std::sqrt(dx * dx + dy * dy);
  if (length <= 1e-5f || thickness <= 0.0f || c.a <= 0.0f) return;
  const float ux = dx / length, uy = dy / length;

  if (style == LineStyle::Dotted) {
    const float spacing = std::fmax(4.0f, thickness * 3.5f);
    float offset = std::fmod(phase, spacing);
    if (offset < 0.0f) offset += spacing;
    const float radius = thickness * 0.5f;
    for (float p = -offset; p <= length; p += spacing) {
      if (p < 0.0f) continue;
      const float px = x0 + ux * p, py = y0 + uy * p;
      rect({px - radius, py - radius, thickness, thickness}, c, radius);
    }
    return;
  }

  const float dash = std::fmax(5.0f, thickness * 4.0f);
  const float gap = std::fmax(3.0f, thickness * 2.5f);
  const float cycle = dash + gap;
  float offset = std::fmod(phase, cycle);
  if (offset < 0.0f) offset += cycle;
  for (float p = -offset; p < length; p += cycle) {
    const float a = std::fmax(0.0f, p);
    const float b = std::fmin(length, p + dash);
    if (b <= a) continue;
    line(x0 + ux * a, y0 + uy * a, x0 + ux * b, y0 + uy * b, c,
         thickness);
  }
}

void DrawList::emitLine(float x0, float y0, float x1, float y1, Color c,
                        float thickness) {
  touch();
  LineInstance l{};
  l.pts[0] = x0;
  l.pts[1] = y0;
  l.pts[2] = x1;
  l.pts[3] = y1;
  l.color[0] = c.r;
  l.color[1] = c.g;
  l.color[2] = c.b;
  l.color[3] = c.a;
  l.params[0] = thickness;
  lines.push_back(l);
  cmds.back().lineN++;
}

void DrawList::fastLine(float x0, float y0, float x1, float y1, Color c,
                        float thickness) {
  const bool vert = (x0 == x1);
  if (!vert && y0 != y1) {
    emitLine(x0, y0, x1, y1, c, thickness);
    return;
  }
  const float dpr = m_atlas ? m_atlas->dpr() : 1.0f;
  const float center = vert ? x0 : y0;
  float a0 = vert ? y0 : x0;
  float a1 = vert ? y1 : x1;
  if (a0 > a1) { float t = a0; a0 = a1; a1 = t; }

  const float span0 = std::floor(a0 * dpr + 0.5f) / dpr;
  const float span1 = std::floor(a1 * dpr + 0.5f) / dpr;
  if (span1 - span0 <= 0) return;

  const float plo = (center - thickness * 0.5f) * dpr;
  const float phi = (center + thickness * 0.5f) * dpr;
  if (phi - plo <= 0) return;

  auto emitBand = [&](float loPx, float hiPx, float coverage) {
    if (hiPx - loPx <= 0 || coverage <= 0) return;
    Color col = {c.r, c.g, c.b, c.a * coverage};
    if (vert)
      rect({loPx / dpr, span0, (hiPx - loPx) / dpr, span1 - span0}, col);
    else
      rect({span0, loPx / dpr, span1 - span0, (hiPx - loPx) / dpr}, col);
  };

  const float coreLo = std::ceil(plo);
  const float coreHi = std::floor(phi);
  if (coreHi < coreLo) {

    emitBand(std::floor(plo), std::floor(plo) + 1, phi - plo);
    return;
  }
  emitBand(coreLo, coreHi, 1.0f);
  emitBand(std::floor(plo), coreLo, coreLo - plo);
  emitBand(coreHi, coreHi + 1, phi - coreHi);
}

void DrawList::polyline(const float* xy, int count, Color c, float thickness) {
  polylineImpl(xy, count, c, thickness, 0.0f);
}

void DrawList::polylineGlow(const float* xy, int count, Color c, float thickness, float blur) {
  if (m_quality == Quality::Fast || blur <= 0.0f) return;
  polylineImpl(xy, count, c, thickness, blur);
}

void DrawList::polylineImpl(const float* xy, int count, Color c, float thickness, float blur) {
  if (!xy || count < 2 || thickness <= 0.0f || c.a <= 0.0f) return;

  static thread_local std::vector<float> dirs;
  static thread_local std::vector<float> joins;
  dirs.assign((size_t)(count - 1) * 2, 0.0f);
  joins.resize((size_t)count * 2);
  for (int i = 0; i + 1 < count; ++i) {
    float dx = xy[(i + 1) * 2] - xy[i * 2];
    float dy = xy[(i + 1) * 2 + 1] - xy[i * 2 + 1];
    const float len = std::sqrt(dx * dx + dy * dy);
    if (len <= 1e-5f) continue;
    dirs[(size_t)i * 2] = dx / len;
    dirs[(size_t)i * 2 + 1] = dy / len;
  }

  auto joinAt = [&](int i, float& jx, float& jy) {
    int prev = i - 1;
    while (prev >= 0 && dirs[(size_t)prev * 2] == 0.0f &&
           dirs[(size_t)prev * 2 + 1] == 0.0f)
      --prev;
    int next = i;
    while (next + 1 < count && dirs[(size_t)next * 2] == 0.0f &&
           dirs[(size_t)next * 2 + 1] == 0.0f)
      ++next;
    const bool hasIn = prev >= 0;
    const bool hasOut = next + 1 < count;
    if (!hasIn && !hasOut) {
      jx = 0.0f;
      jy = 1.0f;
      return;
    }
    if (!hasIn) {
      const float outX = dirs[(size_t)next * 2];
      const float outY = dirs[(size_t)next * 2 + 1];
      jx = -outY;
      jy = outX;
      return;
    }
    if (!hasOut) {
      const float inX = dirs[(size_t)prev * 2];
      const float inY = dirs[(size_t)prev * 2 + 1];
      jx = -inY;
      jy = inX;
      return;
    }

    const float inX = dirs[(size_t)prev * 2];
    const float inY = dirs[(size_t)prev * 2 + 1];
    const float outX = dirs[(size_t)next * 2];
    const float outY = dirs[(size_t)next * 2 + 1];
    const float n0x = -inY, n0y = inX;
    const float n1x = -outY, n1y = outX;
    float mx = n0x + n1x, my = n0y + n1y;
    const float mLen = std::sqrt(mx * mx + my * my);
    if (mLen <= 1e-5f) {
      jx = n1x;
      jy = n1y;
      return;
    }
    mx /= mLen;
    my /= mLen;
    const float denom = std::fabs(mx * n1x + my * n1y);
    const float miter = std::fmin(4.0f, 1.0f / std::fmax(denom, 0.25f));
    jx = mx * miter;
    jy = my * miter;
  };

  for (int i = 0; i < count; ++i)
    joinAt(i, joins[(size_t)i * 2], joins[(size_t)i * 2 + 1]);

  for (int i = 0; i + 1 < count; ++i) {
    if (dirs[(size_t)i * 2] == 0.0f && dirs[(size_t)i * 2 + 1] == 0.0f) continue;

    touch();
    LineInstance l{};
    l.pts[0] = xy[i * 2];
    l.pts[1] = xy[i * 2 + 1];
    l.pts[2] = xy[i * 2 + 2];
    l.pts[3] = xy[i * 2 + 3];
    l.color[0] = c.r;
    l.color[1] = c.g;
    l.color[2] = c.b;
    l.color[3] = c.a;
    l.params[0] = thickness;
    l.params[1] = 1.0f;
    l.params[2] = blur;
    l.joins[0] = joins[(size_t)i * 2];
    l.joins[1] = joins[(size_t)i * 2 + 1];
    l.joins[2] = joins[(size_t)(i + 1) * 2];
    l.joins[3] = joins[(size_t)(i + 1) * 2 + 1];
    lines.push_back(l);
    cmds.back().lineN++;
  }
}

void DrawList::trapezoid(float x0, float yTop0, float yBot0, float x1, float yTop1,
                         float yBot1, Color c) {
  if (x1 < x0) {
    float t = x0; x0 = x1; x1 = t;
    t = yTop0; yTop0 = yTop1; yTop1 = t;
    t = yBot0; yBot0 = yBot1; yBot1 = t;
  }
  if (x1 - x0 < 0.01f) return;
  if (std::isnan(yTop0) || std::isnan(yBot0) || std::isnan(yTop1) ||
      std::isnan(yBot1))
    return;
  touch();
  QuadInstance q{};
  q.rect[0] = x0;
  q.rect[1] = yTop0;
  q.rect[2] = x1;
  q.rect[3] = yTop1;
  setQuadColors(q, c);
  q.params2[0] = 2.0f;
  q.params2[1] = 0.0f;
  q.params2[2] = yBot0;
  q.params2[3] = yBot1;
  quads.push_back(q);
  cmds.back().quadN++;
}

void DrawList::seriesBand(const float* x, const float* yTop, const float* yBot, int n,
                          Color c) {
  for (int i = 0; i + 1 < n; ++i)
    trapezoid(x[i], yTop[i], yBot[i], x[i + 1], yTop[i + 1], yBot[i + 1], c);
}

void DrawList::image(Rect r, Rect uv, float radius, Color tint) {
  if (r.w <= 0 || r.h <= 0 || tint.a <= 0) return;
  r = snap(r);
  touch();
  ImageInstance im{};
  im.dst[0] = r.x;
  im.dst[1] = r.y;
  im.dst[2] = r.w;
  im.dst[3] = r.h;
  im.uv[0] = uv.x;
  im.uv[1] = uv.y;
  im.uv[2] = uv.w;
  im.uv[3] = uv.h;
  im.color[0] = tint.r;
  im.color[1] = tint.g;
  im.color[2] = tint.b;
  im.color[3] = tint.a;
  im.params[0] = radius;
  images.push_back(im);
  cmds.back().imageN++;
}

void DrawList::circle(float cx, float cy, float r, Color c) {
  if (r <= 0.0f) return;
  rectExact({cx - r, cy - r, r * 2.0f, r * 2.0f}, c, r);
}

void DrawList::circleOutline(float cx, float cy, float r, Color c, float t) {
  if (r <= 0.0f) return;
  const bool snapped = m_snap;
  m_snap = false;
  rectOutline({cx - r, cy - r, r * 2.0f, r * 2.0f}, c, t, r);
  m_snap = snapped;
}

void DrawList::text(float x, float baselineY, const char* s, Color c, bool shadow) {
  if (!m_atlas || !s) return;
  collectGlyphs(s);
  emitCachedText(x, baselineY, c, shadow);
}

float DrawList::collectGlyphs(const char* s) {
  m_glyphCache.clear();
  if (!m_atlas || !s) return 0;
  float w = 0;
  const char* p = s;
  while (*p) {
    const Glyph& g = m_atlas->glyph(m_face, utf8_next(p));
    m_glyphCache.push_back(&g);
    w += g.advance * m_textScale + m_tracking;
  }
  return w;
}

void DrawList::emitCachedText(float x, float baselineY, Color c, bool shadow) {
  if (!m_atlas) return;
  const float dpr = m_atlas->dpr();
  const Color sc = m_textShadow;

  const float baseY = std::round(baselineY * dpr) / dpr;
  const float ts = m_textScale;

  float pen = std::round(x * dpr) / dpr;
  for (const Glyph* cached : m_glyphCache) {
    const Glyph& g = *cached;
    if (g.w > 0 && g.h > 0) {
      touch();
      float dx = pen + g.bearingX * ts;
      float dy = baseY + g.bearingY * ts;
      if (shadow) {

        GlyphInstance sh{};
        sh.dst[0] = dx;
        sh.dst[1] = dy + kShadowOffsetY;
        sh.dst[2] = g.w * ts;
        sh.dst[3] = g.h * ts;
        sh.uv[0] = g.u0;
        sh.uv[1] = g.v0;
        sh.uv[2] = g.u1 - g.u0;
        sh.uv[3] = g.v1 - g.v0;
        sh.color[0] = sc.r;
        sh.color[1] = sc.g;
        sh.color[2] = sc.b;
        sh.color[3] = sc.a;
        sh.params[0] = kShadowSoftness * dpr * GlyphAtlas::kOversample;
        glyphShadows.push_back(sh);
        cmds.back().shadowN++;
      }
      GlyphInstance gi{};
      gi.dst[0] = dx;
      gi.dst[1] = dy;
      gi.dst[2] = g.w * ts;
      gi.dst[3] = g.h * ts;
      gi.uv[0] = g.u0;
      gi.uv[1] = g.v0;
      gi.uv[2] = g.u1 - g.u0;
      gi.uv[3] = g.v1 - g.v0;
      gi.color[0] = c.r;
      gi.color[1] = c.g;
      gi.color[2] = c.b;
      gi.color[3] = c.a;
      glyphs.push_back(gi);
      cmds.back().glyphN++;
    }
    pen += g.advance * ts + m_tracking;
  }
}

void DrawList::textAligned(Rect r, const char* s, Color c, Align align, float padX,
                           bool shadow) {
  float w = collectGlyphs(s);
  emitAlignedText(r, w, c, align, padX, shadow);
}

void DrawList::emitAlignedText(Rect r, float w, Color c, Align align, float padX,
                               bool shadow) {
  float x = r.x + padX;
  if (align == Center) x = r.x + (r.w - w) * 0.5f;
  else if (align == Right) x = r.x + r.w - w - padX;
  float baseline = r.y + (r.h - lineHeight()) * 0.5f + ascent();
  emitCachedText(x, baseline, c, shadow);
}

void DrawList::textFit(Rect r, const char* s, Color c, Align align, float padX,
                       bool shadow) {
  float avail = r.w - 2 * padX;
  float w = collectGlyphs(s);
  if (w <= avail) {
    emitAlignedText(r, w, c, align, padX, shadow);
    return;
  }
  float limit = avail - measure("\xe2\x80\xa6");
  if (limit <= 0) return;

  float acc = 0;
  size_t cut = 0;
  for (; cut < m_glyphCache.size(); ++cut) {
    float adv = m_glyphCache[cut]->advance * m_textScale + m_tracking;
    if (acc + adv > limit) break;
    acc += adv;
  }
  m_glyphCache.resize(cut);
  const Glyph& ell = m_atlas->glyph(m_face, 0x2026);
  m_glyphCache.push_back(&ell);
  emitAlignedText(r, acc + ell.advance * m_textScale + m_tracking, c, align, padX, shadow);
}

float DrawList::measure(const char* s) {
  if (!m_atlas || !s) return 0;
  float w = m_atlas->measure(m_face, s) * m_textScale;
  if (m_tracking != 0.0f) {
    int n = 0;
    for (const char* p = s; *p; ++n) utf8_next(p);
    w += m_tracking * (float)n;
  }
  return w;
}
float DrawList::lineHeight() const {
  return (m_atlas ? m_atlas->lineHeight(m_face) : 14) * m_textScale;
}
float DrawList::ascent() const {
  return (m_atlas ? m_atlas->ascent(m_face) : 11) * m_textScale;
}
