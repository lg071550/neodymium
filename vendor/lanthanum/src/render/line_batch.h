#pragma once

#include <webgpu/webgpu.h>
#include <cstdint>

struct LineInstance {
  float pts[4];
  float color[4];
  float params[4];
  float joins[4];
};

struct LineBatch {
  WGPUDevice device = nullptr;
  WGPURenderPipeline pipeline = nullptr;
  WGPUBuffer instances = nullptr;
  WGPUBindGroupLayout storageLayout = nullptr;
  WGPUBindGroup storageGroup = nullptr;
  uint32_t capacity = 0;

  void init(WGPUDevice device, WGPUTextureFormat format, WGPUBindGroupLayout uniformLayout,
            bool blendInSrgb = false);
  void upload(WGPUQueue queue, const LineInstance* data, uint32_t count);

  void draw(WGPURenderPassEncoder pass, uint32_t first, uint32_t count,
            WGPURenderPipeline& lastPipe) const;
};
