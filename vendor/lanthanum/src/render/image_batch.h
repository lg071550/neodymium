#pragma once

#include <webgpu/webgpu.h>
#include <cstdint>

struct ImageInstance {
  float dst[4];
  float uv[4];
  float color[4];
  float params[4];
};

struct ImageBatch {
  WGPUDevice device = nullptr;
  WGPURenderPipeline pipeline = nullptr;
  WGPUBindGroupLayout texLayout = nullptr;
  WGPUBindGroup texGroup = nullptr;
  WGPUBindGroupLayout storageLayout = nullptr;
  WGPUBindGroup storageGroup = nullptr;
  WGPUBuffer instances = nullptr;
  WGPUTexture texture = nullptr;
  WGPUTextureView view = nullptr;
  WGPUSampler sampler = nullptr;
  uint32_t capacity = 0;

  void init(WGPUDevice device, WGPUTextureFormat format, WGPUBindGroupLayout uniformLayout,
            bool blendInSrgb = false);

  void setAtlas(WGPUQueue queue, const uint8_t* rgba, int w, int h);
  bool hasAtlas() const { return texGroup != nullptr; }
  void upload(WGPUQueue queue, const ImageInstance* data, uint32_t count);
  void draw(WGPURenderPassEncoder pass, uint32_t first, uint32_t count,
            WGPURenderPipeline& lastPipe) const;
};
