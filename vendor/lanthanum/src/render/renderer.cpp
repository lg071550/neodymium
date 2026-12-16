#include "renderer.h"
#include "draw_list.h"
#include "line_batch.h"
#include "pipeline.h"

#include <algorithm>
#include <cmath>

static float srgb_to_linear(float c) {
  if (c <= 0.04045f) return c / 12.92f;
  return std::pow((c + 0.055f) / 1.055f, 2.4f);
}

void Renderer::beginInit(const char* canvasSelector) {
  gpu_begin_init(m_gpu, canvasSelector);
}

bool Renderer::ready(const char* ttfPath, float fontSize, float dpr) {
  if (m_failed || m_gpu.failed) return false;
  if (!m_inited) {

    m_fast = m_mode == Mode::Fast ||
             (m_mode == Mode::Auto && gpu_adapter_is_software());
    m_srgbBlend = m_fast || m_browserBlend;
    m_effectsOn = m_browserBlend && !m_fast;
    m_gpu.linearBlendView = m_srgbBlend;
    if (!gpu_poll(m_gpu)) return false;

    m_uniformLayout = pipeline_uniform_layout(m_gpu.device);
    m_uniformBuf = pipeline_uniform_buffer(m_gpu.device);
    m_uniformGroup = pipeline_uniform_group(m_gpu.device, m_uniformLayout, m_uniformBuf);

    m_quads.init(m_gpu.device, m_gpu.renderFormat, m_uniformLayout, m_srgbBlend);
    m_lines.init(m_gpu.device, m_gpu.renderFormat, m_uniformLayout, m_srgbBlend);
    m_images.init(m_gpu.device, m_gpu.renderFormat, m_uniformLayout, m_srgbBlend);
    if (m_effectsOn) {
      m_effects.init(m_gpu.device, m_gpu.renderFormat, m_uniformLayout);
      m_sceneFx.init(m_gpu.device, m_gpu.renderFormat, m_uniformLayout);
    }

    if (!m_atlas.init(m_gpu.device, ttfPath, fontSize, dpr)) {
      m_failed = true;
      gpu_report_error("could not load the embedded font");
      return false;
    }
    m_text.init(m_gpu.device, m_gpu.renderFormat, m_uniformLayout, m_atlas.textureView(),
                m_atlas.sampler(), m_srgbBlend);

    m_dpr = dpr;
    m_fontSize = fontSize;
    m_inited = true;
    return true;
  }

  if (dpr != m_dpr) {
    m_atlas.setDpr(dpr);
    m_text.setAtlas(m_atlas.textureView(), m_atlas.sampler());
    m_dpr = dpr;
  }
  if (fontSize != m_fontSize) {
    m_atlas.setFontSize(fontSize);
    m_text.setAtlas(m_atlas.textureView(), m_atlas.sampler());
    m_fontSize = fontSize;
  }
  return true;
}

void Renderer::setImageAtlas(const uint8_t* rgba, int w, int h) {
  if (!m_inited) return;
  m_images.setAtlas(m_gpu.queue, rgba, w, h);
}

void Renderer::setClearColor(float r, float g, float b) {
  m_clearR = r;
  m_clearG = g;
  m_clearB = b;
}

void Renderer::render(DrawList& list, int physW, int physH, float dpr) {
  if (m_gpu.failed) return;
  gpu_resize(m_gpu, physW, physH);

  WGPUTexture frameTex = nullptr;
  WGPUTextureView view = gpu_next_frame(m_gpu, &frameTex);
  if (!view) return;

  FrameUniforms u{};
  u.screenW = (float)physW;
  u.screenH = (float)physH;
  u.scale = dpr;
  if(m_uniformW!=physW || m_uniformH!=physH || m_uniformScale!=dpr) {
    wgpuQueueWriteBuffer(m_gpu.queue, m_uniformBuf, 0, &u, sizeof(u));
    m_uniformW=physW; m_uniformH=physH; m_uniformScale=dpr;
  }

  if (m_atlas.generation() != m_atlasGen) {
    m_text.setAtlas(m_atlas.textureView(), m_atlas.sampler());
    m_atlasGen = m_atlas.generation();
  }
  m_atlas.flush(m_gpu.queue);
  if(m_quadUpload.changed(list.quads))
    m_quads.upload(m_gpu.queue, list.quads.data(), (uint32_t)list.quads.size());
  uint32_t nShadows = (uint32_t)list.glyphShadows.size();
  const bool shadowsChanged=m_shadowUpload.changed(list.glyphShadows);
  const bool glyphsChanged=m_glyphUpload.changed(list.glyphs);
  if(shadowsChanged || glyphsChanged) m_text.upload(m_gpu.queue, list.glyphShadows.data(), nShadows, list.glyphs.data(),
                (uint32_t)list.glyphs.size());
  if(m_lineUpload.changed(list.lines))
    m_lines.upload(m_gpu.queue, list.lines.data(), (uint32_t)list.lines.size());
  if(m_images.hasAtlas() && m_imageUpload.changed(list.images))
    m_images.upload(m_gpu.queue, list.images.data(), (uint32_t)list.images.size());
  if (m_effectsOn) {
    m_effects.resize(physW, physH);
    m_effects.upload(m_gpu.queue, list.backdrops.data(), (uint32_t)list.backdrops.size(), dpr);
  }
  WGPUTextureView target = m_effectsOn ? m_effects.sceneView() : view;

  WGPUCommandEncoderDescriptor encDesc = {};
  WGPUCommandEncoder encoder = wgpuDeviceCreateCommandEncoder(m_gpu.device, &encDesc);

  WGPURenderPassColorAttachment colorAtt = {};
  colorAtt.view = target;
  colorAtt.depthSlice = WGPU_DEPTH_SLICE_UNDEFINED;
  colorAtt.loadOp = WGPULoadOp_Clear;
  colorAtt.storeOp = WGPUStoreOp_Store;

  if (m_srgbBlend) {
    colorAtt.clearValue = {m_clearR, m_clearG, m_clearB, 1.0f};
  } else {
    colorAtt.clearValue = {srgb_to_linear(m_clearR), srgb_to_linear(m_clearG),
                           srgb_to_linear(m_clearB), 1.0f};
  }

  WGPURenderPassDescriptor passDesc = {};
  passDesc.colorAttachmentCount = 1;
  passDesc.colorAttachments = &colorAtt;
  WGPURenderPassEncoder pass = wgpuCommandEncoderBeginRenderPass(encoder, &passDesc);

  m_stats = {};
  m_stats.cmds = (int)list.cmds.size();
  m_stats.quads = (int)list.quads.size();
  m_stats.glyphs = (int)list.glyphs.size();
  m_stats.lines = (int)list.lines.size();

  int lastX = -1, lastY = -1, lastW = -1, lastH = -1;
  WGPURenderPipeline lastPipe = nullptr;
  wgpuRenderPassEncoderSetBindGroup(pass, 0, m_uniformGroup, 0, nullptr);

  if (m_effectsOn && m_field.strength > 0.0f) {
    m_sceneFx.draw(m_gpu.queue, pass, m_field);
    ++m_stats.drawCalls;
  }
  for (const DrawCmd& cmd : list.cmds) {
    const bool bd = m_effectsOn && cmd.backdrop >= 0 && (uint32_t)cmd.backdrop < m_effects.count();
    if (!bd && cmd.quadN == 0 && cmd.imageN == 0 && cmd.glyphN == 0 && cmd.lineN == 0 &&
        cmd.shadowN == 0)
      continue;
    if (bd) {

      wgpuRenderPassEncoderEnd(pass);
      wgpuRenderPassEncoderRelease(pass);
      m_effects.blur(encoder, m_uniformGroup, (uint32_t)cmd.backdrop);
      colorAtt.loadOp = WGPULoadOp_Load;
      pass = wgpuCommandEncoderBeginRenderPass(encoder, &passDesc);
      wgpuRenderPassEncoderSetBindGroup(pass, 0, m_uniformGroup, 0, nullptr);
      lastPipe = nullptr;
      lastX = lastY = lastW = lastH = -1;
    }
    int x = std::clamp((int)std::round(cmd.clip.x * dpr), 0, physW);
    int y = std::clamp((int)std::round(cmd.clip.y * dpr), 0, physH);
    int w = std::clamp((int)std::round((cmd.clip.x + cmd.clip.w) * dpr), 0, physW) - x;
    int h = std::clamp((int)std::round((cmd.clip.y + cmd.clip.h) * dpr), 0, physH) - y;
    if (w <= 0 || h <= 0) continue;
    if (x != lastX || y != lastY || w != lastW || h != lastH) {
      wgpuRenderPassEncoderSetScissorRect(pass, (uint32_t)x, (uint32_t)y, (uint32_t)w,
                                          (uint32_t)h);
      lastX = x;
      lastY = y;
      lastW = w;
      lastH = h;
    }
    if (bd) {
      m_effects.draw(pass, (uint32_t)cmd.backdrop);
      ++m_stats.drawCalls;
      lastPipe = nullptr;
    }
    if (cmd.quadN) {
      m_quads.draw(pass, cmd.quad0, cmd.quadN, lastPipe);
      ++m_stats.drawCalls;
    }
    if (cmd.imageN && m_images.hasAtlas()) {
      m_images.draw(pass, cmd.image0, cmd.imageN, lastPipe);
      ++m_stats.drawCalls;
    }
    if (cmd.lineN) {
      m_lines.draw(pass, cmd.line0, cmd.lineN, lastPipe);
      ++m_stats.drawCalls;
    }
    if (cmd.shadowN) {
      m_text.draw(pass, cmd.shadow0, cmd.shadowN, lastPipe);
      ++m_stats.drawCalls;
    }
    if (cmd.glyphN) {
      m_text.draw(pass, nShadows + cmd.glyph0, cmd.glyphN, lastPipe);
      ++m_stats.drawCalls;
    }
  }

  wgpuRenderPassEncoderEnd(pass);
  wgpuRenderPassEncoderRelease(pass);
  if (m_effectsOn) m_effects.post(encoder, view, m_uniformGroup, m_gpu.queue, m_post, dpr);

  WGPUCommandBufferDescriptor cmdDesc = {};
  WGPUCommandBuffer cmd = wgpuCommandEncoderFinish(encoder, &cmdDesc);
  wgpuCommandEncoderRelease(encoder);

  wgpuQueueSubmit(m_gpu.queue, 1, &cmd);
  wgpuCommandBufferRelease(cmd);

  gpu_present(m_gpu);
  wgpuTextureViewRelease(view);
  wgpuTextureRelease(frameTex);
}
