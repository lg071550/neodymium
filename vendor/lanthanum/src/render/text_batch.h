#pragma once

#include <webgpu/webgpu.h>
#include <cstdint>

struct GlyphInstance {
  float dst[4];
  float uv[4];
  float color[4];
  float params[4];
};

struct TextBatch {
  WGPUDevice device = nullptr;
  WGPURenderPipeline pipeline = nullptr;
  WGPUBindGroupLayout atlasLayout = nullptr;
  WGPUBindGroup atlasGroup = nullptr;
  WGPUBuffer instances = nullptr;
  WGPUBindGroupLayout storageLayout = nullptr;
  WGPUBindGroup storageGroup = nullptr;
  uint32_t capacity = 0;

  void init(WGPUDevice device, WGPUTextureFormat format, WGPUBindGroupLayout uniformLayout,
            WGPUTextureView atlasView, WGPUSampler atlasSampler, bool blendInSrgb = false);
  void setAtlas(WGPUTextureView view, WGPUSampler sampler);

  void upload(WGPUQueue queue, const GlyphInstance* shadows, uint32_t shadowCount,
              const GlyphInstance* texts, uint32_t textCount);

  void draw(WGPURenderPassEncoder pass, uint32_t first, uint32_t count,
            WGPURenderPipeline& lastPipe) const;
};
