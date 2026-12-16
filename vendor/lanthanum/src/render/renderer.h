#include "upload_cache.h"
#pragma once

#include "../gpu/wgpu_context.h"
#include "effects.h"
#include "glyph_atlas.h"
#include "image_batch.h"
#include "line_batch.h"
#include "quad_batch.h"
#include "scene_fx.h"
#include "text_batch.h"

class DrawList;

struct Renderer {
  void beginInit(const char* canvasSelector);

  bool ready(const char* ttfPath, float fontSize, float dpr);

  enum class Mode { Auto, Full, Fast };
  void setMode(Mode m) { m_mode = m; }

  void setBrowserBlend(bool on) { m_browserBlend = on; }
  bool effectsEnabled() const { return m_effectsOn; }

  void setPostFx(const PostFx& fx) { m_post = fx; }

  bool fastPath() const { return m_fast; }

  void setImageAtlas(const uint8_t* rgba, int w, int h);

  void setSceneField(const SceneField& f) { m_field = f; }

  void setClearColor(float r, float g, float b);

  void render(DrawList& list, int physW, int physH, float dpr);

  struct Stats {
    int drawCalls = 0, cmds = 0, quads = 0, glyphs = 0, lines = 0;
  };
  const Stats& stats() const { return m_stats; }

  GlyphAtlas* atlas() { return &m_atlas; }

private:
  GpuContext m_gpu;
  WGPUBuffer m_uniformBuf = nullptr;
  WGPUBindGroupLayout m_uniformLayout = nullptr;
  WGPUBindGroup m_uniformGroup = nullptr;
  UploadCache<QuadInstance> m_quadUpload;
  UploadCache<GlyphInstance> m_glyphUpload, m_shadowUpload;
  UploadCache<LineInstance> m_lineUpload;
  UploadCache<ImageInstance> m_imageUpload;
  int m_uniformW=-1, m_uniformH=-1;
  float m_uniformScale=-1;
  QuadBatch m_quads;
  TextBatch m_text;
  LineBatch m_lines;
  ImageBatch m_images;
  SceneFx m_sceneFx;
  SceneField m_field;
  GlyphAtlas m_atlas;
  Effects m_effects;
  PostFx m_post;
  bool m_browserBlend = false;
  bool m_srgbBlend = false;
  bool m_effectsOn = false;

  Mode m_mode = Mode::Auto;
  bool m_fast = false;
  bool m_inited = false;
  bool m_failed = false;
  float m_dpr = 1.0f;
  float m_fontSize = 0.0f;
  float m_clearR = 0, m_clearG = 0, m_clearB = 0;

  Stats m_stats;
  uint32_t m_atlasGen = 0;
};
